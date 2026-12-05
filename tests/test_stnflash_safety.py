"""Safety properties of the firmware updater, against the simulated device.

These pin down what the updater does on the paths where an adapter could be left without
firmware: which failures restart the adapter, which leave it in its bootloader, and that a
chunk is never written twice or out of order whatever the link does.
"""

import contextlib
import random

import pytest

from test_stnflash import FakeDevice, connected, make_file, s, spec_crc, spec_frame

RERUN = "--recover --execute"
UNTOUCHED = "existing firmware is still valid"


@pytest.fixture
def cli(monkeypatch, tmp_path):
    device = FakeDevice()
    monkeypatch.setattr(s, "open_port", lambda path, baud=115200: device)
    monkeypatch.setattr(s, "find_port", lambda requested: "fake")
    monkeypatch.setattr(s, "_clock", device.clock)
    monkeypatch.setattr(s, "_sleep", device.sleep)
    monkeypatch.setattr(s, "keep_awake", contextlib.nullcontext)
    monkeypatch.setattr("builtins.input", lambda prompt="": "flash")
    monkeypatch.setattr(s, "_is_terminal", lambda: True)

    def run(*argv, body=b"\x77" * 4096, device_ids=(0x2232,)):
        path = tmp_path / "fw.bin"
        path.write_bytes(make_file(device_ids=device_ids, body=body))
        return s.main([a if a != "FILE" else str(path) for a in argv])

    return device, run


def on_command(device, command, action):
    """Run `action` just before the device handles a packet carrying `command`."""
    original = device._packet

    def packet(body):
        if body and body[0] == command:
            action()
        original(body)

    device._packet = packet


# --------------------------------------------------------------------------
# The wrong file never reaches the device

def test_force_does_not_override_the_device_id_check(cli, capsys):
    device, run = cli
    assert run("update", "FILE", "--execute", "--force", device_ids=(0x2230, 0x2231)) == 1
    assert "nothing written" in capsys.readouterr().err
    assert 0x30 not in device.commands and 0x31 not in device.commands
    assert device.firmware_valid


def test_a_file_that_does_not_parse_is_refused_before_the_port_is_opened(monkeypatch, tmp_path, capsys):
    opened = []
    monkeypatch.setattr(s, "open_port", lambda path, baud=115200: opened.append(path))
    monkeypatch.setattr(s, "find_port", lambda requested: "fake")
    path = tmp_path / "fw.bin"
    path.write_bytes(b"STNFWv05\x01\x22\x32\x00")
    assert s.main(["update", str(path), "--execute"]) == 1
    assert "error" in capsys.readouterr().err and opened == []
    assert s.main(["update", str(tmp_path / "missing.bin"), "--execute"]) == 1
    assert "cannot read" in capsys.readouterr().err and opened == []


def test_dry_run_is_the_default_and_never_starts_an_upload(cli):
    device, run = cli
    assert run("update", "FILE") == 0
    assert run("update", "FILE", "--force") == 0
    assert run("update", "FILE", "--chunk-size", "16") == 0
    assert 0x30 not in device.commands and 0x31 not in device.commands


# --------------------------------------------------------------------------
# Failures before anything is written put the adapter back into its firmware

def test_failure_while_reading_device_details_leaves_the_bootloader(cli, capsys):
    device, run = cli
    device.lose_request[0x07] = 1000
    assert run("update", "FILE", "--execute") == 1
    assert "GetDevID" in capsys.readouterr().err
    assert 0x30 not in device.commands and device.commands[-1] == 0x02
    assert device.firmware_valid and device.closed


def test_interrupt_while_reading_device_details_leaves_the_bootloader(cli):
    device, run = cli

    def interrupt():
        raise KeyboardInterrupt

    on_command(device, 0x0A, interrupt)
    assert run("update", "FILE", "--execute") == 130
    assert 0x30 not in device.commands and device.commands[-1] == 0x02
    assert device.closed


def test_a_port_that_fails_at_once_is_reported_and_closed(cli, capsys):
    device, run = cli
    device.mode = "dead"
    device.unplug_raises = True
    assert run("update", "FILE", "--execute") == 1
    assert "serial port failure" in capsys.readouterr().err
    assert device.closed and device.commands == []


# --------------------------------------------------------------------------
# After StartUpload, the adapter is restarted only if its old firmware is intact

def test_refused_upload_with_firmware_no_longer_valid_stays_in_the_bootloader(cli, capsys):
    device, run = cli

    def refuse_after_erasing():
        device.firmware_valid = False
        device.refuse_start_upload = 0x80

    on_command(device, 0x30, refuse_after_erasing)
    assert run("update", "FILE", "--execute") == 1
    err = capsys.readouterr().err
    assert "programming error" in err and RERUN in err and UNTOUCHED not in err
    assert 0x02 not in device.commands and device.mode == "bootloader"


def test_unplug_during_start_upload_gives_recovery_advice(cli, capsys):
    device, run = cli

    def unplug():
        device.mode = "dead"
        device.unplug_raises = True

    on_command(device, 0x30, unplug)
    assert run("update", "FILE", "--execute") == 1
    err = capsys.readouterr().err
    assert RERUN in err and UNTOUCHED not in err
    assert 0x02 not in device.commands and device.closed


def test_interrupt_before_the_first_chunk_restarts_only_an_adapter_with_valid_firmware(cli, capsys):
    device, run = cli
    device.interrupt_at_chunk = 0
    assert run("update", "FILE", "--execute") == 1
    err = capsys.readouterr().err
    # The simulated device has no valid firmware once StartUpload is accepted.
    assert "interrupted" in err and RERUN in err and UNTOUCHED not in err
    assert 0x02 not in device.commands and device.chunk_writes == 0


def test_a_second_interrupt_while_checking_the_device_still_gives_recovery_advice(cli, capsys):
    device, run = cli

    def interrupt():
        raise KeyboardInterrupt

    # The first interrupt arrives with StartUpload, before any chunk is sent, so the tool asks
    # the bootloader whether the old firmware is still valid. The second arrives with that question.
    on_command(device, 0x30, interrupt)
    on_command(device, 0x0F, lambda: interrupt() if device.commands.count(0x0F) else None)
    assert run("update", "FILE", "--execute") == 1
    assert RERUN in capsys.readouterr().err
    assert 0x02 not in device.commands


def sent(device):
    """Commands the device has handled, plus the chunk that interrupted it."""
    return device.commands + ([0x31] if device.expected_size is not None else [])


def test_chunk_acknowledged_with_the_wrong_number_is_never_counted_as_written(cli, capsys):
    device, run = cli
    original = device._ack

    def ack(command, data=b""):
        original(command, b"\xff\xff" if command == 0x31 else data)

    device._ack = ack
    assert run("update", "FILE", "--execute") == 1
    err = capsys.readouterr().err
    assert RERUN in err and "confirms the firmware is valid" not in err
    assert 0x02 not in device.commands


def test_success_is_reported_only_after_the_bootloader_says_valid(cli, capsys):
    device, run = cli
    statuses = []
    on_command(device, 0x0F, lambda: statuses.append((device.chunk_writes, device.firmware_valid)))
    assert run("update", "FILE", "--execute") == 0
    assert "confirms the firmware is valid" in capsys.readouterr().out
    # Asked once before the upload and once after every chunk was written, never in between.
    assert statuses == [(0, True), (4, True)]
    assert device.commands.index(0x02, device.commands.index(0x30)) > len(device.commands) - 2


def test_a_bootloader_offering_chunks_too_small_to_use_fails_without_sending_a_chunk(cli, capsys):
    device, run = cli
    device.max_chunk = 8
    assert run("update", "FILE", "--execute") == 1
    assert "below the minimum" in capsys.readouterr().err
    assert 0x31 not in device.commands


# --------------------------------------------------------------------------
# Whatever the link does, each chunk is written once, in order, or the upload fails

FAULTS = ("lose_request", "lose_reply", "crc_nack", "garble_reply", "duplicate_reply")


@pytest.mark.parametrize("seed", range(40))
def test_random_link_faults_never_write_a_chunk_twice_or_report_a_bad_image(seed):
    rng = random.Random(seed)
    device = FakeDevice(max_chunk=rng.choice([64, 256, 1024, 2048]))
    size = 16 * rng.randrange(1, 400)
    body = bytes(rng.randrange(256) for _ in range(size))
    firmware = s.parse_firmware(make_file(body=body))
    boot = connected(device)
    for _ in range(rng.randrange(1, 5)):
        table = getattr(device, rng.choice(FAULTS))
        command = rng.choice([0x30, 0x31, 0x31, 0x31, 0x01])
        table[command] = table.get(command, 0) + rng.randrange(1, 4)
    device.replay_crc_nack = rng.random() < 0.3
    device.lose_crc_nack = rng.randrange(0, 2)

    chunk = min(1024, device.max_chunk) // 16 * 16
    expected_chunks = -(-size // chunk)
    try:
        boot.upload(firmware)
    except s.StnError:
        # A failed upload wrote a prefix of the image, each chunk once.
        assert device.chunk_writes <= expected_chunks
        assert bytes(device.images[-1]) == body[:len(device.images[-1])] if device.images else True
        assert boot.chunks_acknowledged <= device.chunk_writes
        return
    assert bytes(device.images[-1]) == body
    assert device.chunk_writes == expected_chunks == boot.chunks_acknowledged
    assert boot.firmware_valid()


@pytest.mark.parametrize("seed", range(20))
def test_random_link_faults_through_the_command_line_end_valid_or_with_advice(cli, capsys, seed):
    device, run = cli
    rng = random.Random(1000 + seed)
    body = bytes(rng.randrange(256) for _ in range(16 * rng.randrange(1, 300)))

    def arm():
        for _ in range(rng.randrange(1, 4)):
            table = getattr(device, rng.choice(FAULTS))
            command = rng.choice([0x30, 0x31, 0x31, 0x0F, 0x01])
            table[command] = table.get(command, 0) + rng.randrange(1, 8)

    on_command(device, 0x30, lambda: arm() if not device.images else None)
    status = run("update", "FILE", "--execute", body=body)
    out, err = capsys.readouterr()
    if status == 0:
        assert bytes(device.images[-1]) == body and device.firmware_valid
        assert "confirms the firmware is valid" in out
    else:
        assert status == 1 and "confirms the firmware is valid" not in out
        assert RERUN in err or UNTOUCHED in err
        if UNTOUCHED in err:
            assert device.chunk_writes == 0 and device.firmware_valid
    assert device.closed


# --------------------------------------------------------------------------
# Parsing and framing never fail in an unexpected way

def test_damaged_firmware_files_parse_or_are_refused_cleanly():
    rng = random.Random(7)
    good = [
        make_file(),
        make_file(device_ids=(0x2230, 0x2231, 0x2232), body=b"\x10" * 64),
        make_file(descriptors=[(0x10, 0xFF, 1, b"A" * 32), (0x00, 0xFF, 0xFF, b"B" * 48)]),
        make_file(descriptors=[(0x00, 1, 0xFF, b"A" * 32), (0x01, 2, 0xFF, b"B" * 16), (0x00, 0xFF, 0xFF, b"C" * 16)]),
    ]
    parsed = refused = 0
    for _ in range(4000):
        blob = bytearray(rng.choice(good))
        for _ in range(rng.randrange(1, 4)):
            if not blob:
                break
            kind = rng.randrange(3)
            at = rng.randrange(min(len(blob), 48))
            if kind == 0:
                blob[at] = rng.randrange(256)
            elif kind == 1:
                del blob[at:]
            else:
                del blob[at:at + rng.randrange(1, 13)]
        try:
            firmware = s.parse_firmware(bytes(blob))
        except s.FirmwareFileError:
            refused += 1
            continue
        parsed += 1
        assert firmware.device_ids and firmware.images
        for image in firmware.images:
            assert image.data and bytes(blob[image.offset:image.offset + len(image.data)]) == image.data
            assert image.type in (0x00, 0x01, 0x10)
            for link in (image.next_index, image.error_index):
                assert link is None or 0 <= link < len(firmware.images)
    assert parsed > 100 and refused > 100


def test_frames_survive_the_round_trip_for_any_payload():
    rng = random.Random(11)
    for _ in range(500):
        command = rng.randrange(0x40)
        payload = bytes(rng.choice([0x55, 0x04, 0x05, rng.randrange(256)]) for _ in range(rng.randrange(0, 80)))
        frame = s.encode_frame(command, payload)
        assert frame == spec_frame(bytes([command, len(payload) >> 8, len(payload) & 0xFF]) + payload)
        scanner = s.FrameScanner()
        bodies = [body for body in (scanner.feed(byte) for byte in b"\x00U\x04" + frame + frame) if body is not None]
        assert len(bodies) == 2 and bodies[0] == bodies[1]
        assert bodies[0][0] == command and bodies[0][3:-2] == payload and spec_crc(bodies[0]) == 0


def test_noise_is_never_decoded_as_an_acknowledgement():
    rng = random.Random(13)
    accepted = 0
    for _ in range(300):
        scanner = s.FrameScanner()
        stream = bytes(rng.choice([0x55, 0x55, 0x04, 0x05, 0x46, 0x02, rng.randrange(256)]) for _ in range(400))
        for byte in stream:
            body = scanner.feed(byte)
            if body is None:
                continue
            response = s.decode_response(body)
            if response is not None:
                accepted += 1
                assert spec_crc(body) == 0 and body[1] == len(response.data)
    # A 16-bit CRC lets through about one random frame in 65536.
    assert accepted <= 2


def test_a_corrupted_reply_is_never_taken_for_the_real_one():
    rng = random.Random(17)
    good = spec_frame(bytes([0x40 | 0x0F, 1, 1]))
    for _ in range(300):
        damaged = bytearray(good)
        at = rng.randrange(2, len(damaged) - 1)
        damaged[at] ^= 1 << rng.randrange(8)
        scanner = s.FrameScanner()
        for byte in bytes(damaged):
            body = scanner.feed(byte)
            if body is not None:
                assert s.decode_response(body) is None


def test_firmware_valid_needs_a_well_formed_nonzero_answer():
    device = FakeDevice()
    boot = connected(device)
    assert boot.firmware_valid() is True
    device.firmware_valid = False
    assert boot.firmware_valid() is False
    device.firmware_valid = True
    device.garble_reply[0x0F] = 1
    assert boot.firmware_valid() is True
    assert device.commands.count(0x01) == 1

