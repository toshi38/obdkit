"""What the updater refuses before it sends anything, which port it will talk to, and what it
tells the user when it is stopped.

Everything here runs against the simulated device or against a recorder that stands in for
some other serial device. Nothing opens a real port.
"""

import contextlib
import hashlib
import shlex
import signal

import pytest

from test_stnflash import FakeDevice, connected, make_file, s, spec_frame
from test_stnflash_safety import on_command

PORT = "/dev/cu.usbserial-TEST"
CONNECT_FRAME = spec_frame(b"\x03\x00\x00")
IDENTITY_QUERY = b"STDIX\r"
RECOVER = "--recover --execute"
MAYBE_IN_BOOTLOADER = "may still be in its bootloader"


class Bystander:
    """A serial device that is not the adapter. It records every byte it is sent."""

    def __init__(self, reply=None):
        self.reply = reply
        self.received = bytearray()
        self.rx = bytearray()
        self.now = 0.0
        self.timeout = 0.02
        self.closed = False

    def clock(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    def close(self):
        self.closed = True

    def reset_input_buffer(self):
        self.rx.clear()

    def read(self, size):
        if not self.rx:
            self.now += self.timeout
            return b""
        out = bytes(self.rx[:size])
        del self.rx[:size]
        return out

    def write(self, data):
        self.received += data
        if self.reply is not None and data.endswith(b"\r"):
            self.rx += self.reply


class Rig:
    def __init__(self, monkeypatch, tmp_path):
        self.device = FakeDevice()
        self.ports = [s.SerialPortInfo(PORT, 0x0403, 0x6015, "OBDLink EX")]
        self.opened = []
        self.answers = []
        self.prompts = []
        self.path = tmp_path / "fw.bin"
        monkeypatch.setattr(s, "list_serial_ports", lambda: list(self.ports))
        monkeypatch.setattr(s, "open_port", self._open)
        monkeypatch.setattr(s, "_clock", lambda: self.device.clock())
        monkeypatch.setattr(s, "_sleep", lambda seconds: self.device.sleep(seconds))
        monkeypatch.setattr(s, "keep_awake", contextlib.nullcontext)
        monkeypatch.setattr("builtins.input", self._input)

    def _open(self, path, baud=115200):
        self.opened.append(path)
        return self.device

    def _input(self, prompt=""):
        self.prompts.append(prompt)
        if not self.answers:
            raise EOFError
        return self.answers.pop(0)

    def run(self, *argv, blob=None):
        """Run the tool. FILE stands for the firmware file and SHA for its SHA-256."""
        if blob is not None or not self.path.exists():
            self.path.write_bytes(make_file(body=b"\x77" * 4096) if blob is None else blob)
        digest = hashlib.sha256(self.path.read_bytes()).hexdigest()
        return s.main([{"FILE": str(self.path), "SHA": digest}.get(a, a) for a in argv])

    def untouched(self):
        """The simulated adapter was never asked to enter its bootloader or to write."""
        return self.opened == [] or (self.device.commands == [] and b"ATZ" not in self.device.lines)


@pytest.fixture
def rig(monkeypatch, tmp_path):
    return Rig(monkeypatch, tmp_path)


def interrupt():
    raise KeyboardInterrupt


def waiting_in_bootloader(device):
    """Put the simulated adapter where an interrupted update leaves it after a replug."""
    device.firmware_valid = False
    device._restart()
    device.sleep(1.0)
    device.lines.clear()
    device.commands.clear()


# --------------------------------------------------------------------------
# A truncated or damaged file is refused before anything is sent (issue 50)

@pytest.mark.parametrize("cut", range(1, 16))
def test_single_image_that_is_not_a_multiple_of_16_bytes_is_refused(cut):
    with pytest.raises(s.FirmwareFileError, match="multiple of 16"):
        s.parse_firmware(make_file(body=b"\x33" * 4096)[:-cut])


def test_described_image_that_is_not_a_multiple_of_16_bytes_is_refused():
    with pytest.raises(s.FirmwareFileError, match="multiple of 16"):
        s.parse_firmware(make_file(descriptors=[(0x00, 0xFF, 0xFF, b"A" * 40)]))


def test_file_with_descriptors_must_end_where_its_last_image_ends():
    blob = make_file(descriptors=[(0x00, 1, 0xFF, b"A" * 32), (0x00, 0xFF, 0xFF, b"B" * 48)])
    s.parse_firmware(blob)
    with pytest.raises(s.FirmwareFileError, match="after its last image"):
        s.parse_firmware(blob + b"\x00" * 16)
    with pytest.raises(s.FirmwareFileError, match="outside the file"):
        s.parse_firmware(blob[:-16])


@pytest.mark.parametrize("extra", [(), ("--force",), ("--execute",), ("--execute", "--force")])
def test_truncated_file_is_refused_before_the_port_is_opened(rig, capsys, extra):
    rig.answers = ["flash"]
    assert rig.run("update", "FILE", *extra, blob=make_file(body=b"\x77" * 4096)[:-5]) == 1
    assert "multiple of 16" in capsys.readouterr().err
    assert rig.opened == [] and rig.prompts == []


def test_inspect_and_update_print_the_sha256_of_the_file(rig, capsys):
    blob = make_file(body=b"\x21" * 160)
    digest = hashlib.sha256(blob).hexdigest()
    assert rig.run("inspect", "FILE", blob=blob) == 0
    assert digest in capsys.readouterr().out
    assert rig.run("update", "FILE") == 0
    assert digest in capsys.readouterr().out


@pytest.mark.parametrize("extra", [(), ("--force",), ("--execute",), ("--execute", "--force")])
def test_file_that_does_not_match_the_pinned_sha256_is_refused(rig, capsys, extra):
    good = make_file(body=b"\x77" * 4096)
    pin = hashlib.sha256(good).hexdigest()
    # Cut on a 16 byte boundary, and one flipped bit: neither is visible in the file format.
    for damaged in (good[:-16], good[:200] + bytes([good[200] ^ 1]) + good[201:]):
        s.parse_firmware(damaged)
        assert rig.run("update", "FILE", "--sha256", pin, *extra, blob=damaged) == 1
        assert "SHA-256" in capsys.readouterr().err
    assert rig.opened == [] and rig.prompts == []


def test_pinned_file_is_flashed_without_a_question(rig, capsys):
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    assert rig.prompts == [] and bytes(rig.device.images[0]) == b"\x77" * 4096
    assert "confirms the firmware is valid" in capsys.readouterr().out


def test_sha256_is_accepted_in_upper_case(rig):
    rig.run("inspect", "FILE")
    digest = hashlib.sha256(rig.path.read_bytes()).hexdigest().upper()
    assert rig.run("update", "FILE", "--sha256", digest) == 0


@pytest.mark.parametrize("value", ["", "abc", "g" * 64, "0" * 63, "0" * 65])
def test_malformed_sha256_is_a_usage_error(rig, value):
    with pytest.raises(SystemExit):
        rig.run("update", "FILE", "--sha256", value)
    assert rig.opened == []


def test_unpinned_single_image_file_names_the_risk_and_asks(rig, capsys):
    rig.answers = ["flash"]
    assert rig.run("update", "FILE", "--execute") == 0
    out = capsys.readouterr().out
    assert len(rig.prompts) == 1 and "flash" in rig.prompts[0]
    assert "no length and no checksum" in out and "--sha256" in out
    assert hashlib.sha256(rig.path.read_bytes()).hexdigest() in out
    assert bytes(rig.device.images[0]) == b"\x77" * 4096


def test_unpinned_file_with_descriptors_names_the_missing_checksum(rig, capsys):
    rig.answers = ["flash"]
    blob = make_file(descriptors=[(0x00, 0xFF, 0xFF, b"A" * 64)])
    assert rig.run("update", "FILE", "--execute", blob=blob) == 0
    out = capsys.readouterr().out
    assert "no checksum" in out and "no length and no checksum" not in out


@pytest.mark.parametrize("answers", [[], [""], ["no"], ["y"], ["yes"], ["FLASH "]])
@pytest.mark.parametrize("extra", [(), ("--force",)])
def test_anything_but_the_word_flash_declines(rig, capsys, answers, extra):
    rig.answers = list(answers)
    assert rig.run("update", "FILE", "--execute", *extra) == 1
    assert "nothing was sent" in capsys.readouterr().err
    assert rig.opened == [] and len(rig.prompts) == 1


def test_dry_run_asks_nothing(rig, capsys):
    assert rig.run("update", "FILE") == 0
    assert rig.prompts == [] and "Dry run" in capsys.readouterr().out


def test_image_needing_more_chunks_than_the_protocol_numbers_is_refused_first(rig, capsys):
    blob = make_file(body=b"\x00" * (16 * 0x10001))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute", "--chunk-size", "16", blob=blob) == 1
    assert "chunks" in capsys.readouterr().err and rig.opened == []


def test_chunk_count_is_checked_again_against_the_size_the_bootloader_allows():
    device = FakeDevice(max_chunk=16)
    boot = connected(device)
    with pytest.raises(s.StnError, match="chunks"):
        boot.upload(s.parse_firmware(make_file(body=b"\x00" * (16 * 0x10001))))
    assert 0x31 not in device.commands


# --------------------------------------------------------------------------
# What --force does: it allows an untested bootloader major version, and nothing else

def info_for(device_id=0x2232, bootloader=(4, 4)):
    return s.DeviceInfo(bootloader, device_id, "OBDLink EX", "2.7.1", "12345678", True, None)


@pytest.mark.parametrize("force", [False, True])
def test_force_never_changes_the_device_id_check(force):
    firmware = s.parse_firmware(make_file(device_ids=(0x2230, 0x2231)))
    assert "0x2232" in s.fit_problem(firmware, info_for(), force)
    assert s.fit_problem(s.parse_firmware(make_file()), info_for(), force) is None


@pytest.mark.parametrize("major", [0, 1, 5, 7, 255])
def test_force_allows_an_untested_bootloader_major_and_only_for_a_matching_device(major):
    firmware = s.parse_firmware(make_file())
    assert "untested" in s.fit_problem(firmware, info_for(bootloader=(major, 0)), False)
    assert s.fit_problem(firmware, info_for(bootloader=(major, 0)), True) is None
    assert s.fit_problem(firmware, info_for(device_id=0x2231, bootloader=(major, 0)), True) is not None


def test_force_does_not_turn_an_invalid_result_into_success(rig, capsys):
    original = rig.device._chunk

    def chunk(data):
        original(data)
        rig.device.firmware_valid = False

    rig.device._chunk = chunk
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute", "--force") == 1
    out, err = capsys.readouterr()
    assert "not valid" in err and RECOVER in err and "confirms the firmware is valid" not in out


def test_force_does_not_make_the_tool_talk_to_something_that_is_not_an_stn_device(rig, capsys):
    rig.device = Bystander(reply=b"ELM327 v1.5\r\r>")
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute", "--force") == 1
    assert "not an STN" in capsys.readouterr().err
    assert rig.device.received.replace(IDENTITY_QUERY, b"") == b""


# --------------------------------------------------------------------------
# Which port the tool will talk to, and what it sends before it knows (issue 55)

def other(name, vid=0x1A86, pid=0x7523, product="USB Serial"):
    return s.SerialPortInfo(name, vid, pid, product)


def test_the_only_port_with_the_adapters_usb_id_is_chosen(rig):
    rig.ports = [other("/dev/cu.usbserial-1"), s.SerialPortInfo("/dev/cu.Bluetooth", None, None, ""),
                 s.SerialPortInfo(PORT, 0x0403, 0x6015, "OBDLink EX")]
    assert s.find_port(None) == PORT
    assert s.find_port(PORT) == PORT


def test_no_candidate_is_refused_and_the_ports_are_listed(rig):
    rig.ports = [other("/dev/cu.usbserial-1"), other("/dev/cu.usbserial-2", 0x0403, 0x6001, "FT232R")]
    with pytest.raises(s.StnError) as caught:
        s.find_port(None)
    text = str(caught.value)
    assert "/dev/cu.usbserial-1" in text and "1a86:7523" in text and "0403:6001" in text
    rig.ports = []
    with pytest.raises(s.StnError, match="no serial port"):
        s.find_port(None)


def test_several_candidates_are_refused_and_listed(rig):
    rig.ports = [s.SerialPortInfo(PORT, 0x0403, 0x6015, "OBDLink EX"),
                 s.SerialPortInfo("/dev/cu.usbserial-B", 0x0403, 0x6015, "FT230X Basic UART")]
    with pytest.raises(s.StnError) as caught:
        s.find_port(None)
    assert PORT in str(caught.value) and "/dev/cu.usbserial-B" in str(caught.value) and "--port" in str(caught.value)
    assert s.find_port("/dev/cu.usbserial-B") == "/dev/cu.usbserial-B"


def test_explicit_port_with_another_usb_id_is_refused(rig):
    rig.ports.append(other("/dev/cu.usbserial-1"))
    rig.ports.append(s.SerialPortInfo("/dev/cu.Bluetooth", None, None, ""))
    for name in ("/dev/cu.usbserial-1", "/dev/cu.Bluetooth"):
        with pytest.raises(s.StnError, match="0403:6015"):
            s.find_port(name)


def test_explicit_port_the_system_does_not_list_is_refused(rig):
    with pytest.raises(s.StnError, match="not a serial port"):
        s.find_port("/dev/cu.usbserial-GONE")


@pytest.mark.parametrize("argv", [("info",), ("update", "FILE"), ("update", "FILE", "--sha256", "SHA", "--execute"),
                                  ("info", "--port", "/dev/cu.usbserial-1"),
                                  ("info", "--port", "/dev/cu.usbserial-1", "--recover")])
def test_no_port_is_opened_when_the_adapter_is_not_there(rig, capsys, argv):
    rig.ports = [other("/dev/cu.usbserial-1")]
    assert rig.run(*argv) == 1
    assert "/dev/cu.usbserial-1" in capsys.readouterr().err and rig.opened == []


@pytest.mark.parametrize("argv", [("info",), ("update", "FILE"), ("update", "FILE", "--sha256", "SHA", "--execute"),
                                  ("update", "FILE", "--sha256", "SHA", "--execute", "--force"),
                                  ("info", "--port", PORT)])
def test_silent_device_is_sent_two_identity_queries_and_nothing_else(rig, capsys, argv):
    rig.device = Bystander()
    assert rig.run(*argv) == 1
    err = capsys.readouterr().err
    assert bytes(rig.device.received) == IDENTITY_QUERY * 2
    assert "--recover" in err and PORT in err and rig.device.closed


@pytest.mark.parametrize("reply", [b"?\r\r>", b"ELM327 v1.5\r\r>", b"login: \r\n>", b"OK\r\r>",
                                   b"Device: something\rFirmware: other v1\r\r>"])
@pytest.mark.parametrize("recover", [False, True])
def test_device_that_answers_but_is_not_stn_gets_no_reset_and_no_frames(rig, capsys, reply, recover):
    rig.device = Bystander(reply=reply)
    extra = ("--port", PORT, "--recover") if recover else ()
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute", *extra) == 1
    assert "not an STN" in capsys.readouterr().err
    received = bytes(rig.device.received)
    assert received.replace(IDENTITY_QUERY, b"") == b"" and received.count(IDENTITY_QUERY) <= 3
    assert rig.device.closed


def test_identity_is_found_behind_input_left_on_the_adapters_line(rig, capsys):
    rig.device.line += b"01"
    assert rig.run("info") == 0
    assert "STN2232" in capsys.readouterr().out
    assert rig.device.lines[:2] == [b"01STDIX", b"STDIX"]


def test_recover_needs_the_port_to_be_named(rig, capsys):
    waiting_in_bootloader(rig.device)
    assert rig.run("info", "--recover") == 1
    assert "--port" in capsys.readouterr().err and rig.opened == []


def test_recover_sends_only_connect_frames_and_never_a_reset_command(rig, capsys):
    rig.device = Bystander()
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute", "--port", PORT, "--recover") == 1
    assert "no bootloader answered" in capsys.readouterr().err
    received = bytes(rig.device.received)
    assert received.startswith(IDENTITY_QUERY * 2)
    frames = received[2 * len(IDENTITY_QUERY):]
    assert frames and frames.replace(CONNECT_FRAME, b"") == b""
    assert len(frames) // len(CONNECT_FRAME) <= 13


def test_adapter_waiting_in_its_bootloader_is_only_reached_with_recover(rig, capsys):
    waiting_in_bootloader(rig.device)
    assert rig.run("info") == 1
    err = capsys.readouterr().err
    assert "--recover" in err and rig.device.commands == []
    assert rig.run("info", "--port", PORT, "--recover") == 0
    assert "NOT VALID" in capsys.readouterr().out
    assert rig.device.lines == [] and rig.device.commands[0] == 0x03


def test_recover_on_an_adapter_running_firmware_works_like_a_normal_run(rig, capsys):
    assert rig.run("update", "FILE", "--port", PORT, "--recover") == 0
    assert "Dry run" in capsys.readouterr().out
    assert rig.device.lines.count(b"ATZ") == 1


# --------------------------------------------------------------------------
# Whatever stops the tool, the user is told where the adapter is (issue 54)

def recovery_argv(err):
    """The command the advice tells the user to run, as arguments for main()."""
    lines = [line.strip() for line in err.splitlines() if line.startswith("    ")]
    assert len(lines) == 1, err
    words = shlex.split(lines[0])
    assert words[:2] == ["uv", "run"] and words[2].endswith("stnflash.py")
    return words[3:]


@pytest.mark.parametrize("replug", [False, True])
def test_the_recovery_command_from_the_advice_finishes_an_interrupted_update(rig, capsys, replug):
    rig.device.interrupt_at_chunk = 2
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "interrupted" in err and RECOVER in err and PORT in err
    argv = recovery_argv(err)
    assert argv[0] == "update" and "--sha256" in argv

    rig.device.interrupt_at_chunk = None
    if replug:
        rig.device._restart()
        rig.device.sleep(1.0)
    rig.device.lines.clear()
    assert s.main(argv) == 0
    assert "confirms the firmware is valid" in capsys.readouterr().out
    assert bytes(rig.device.images[-1]) == b"\x77" * 4096 and rig.device.lines.count(b"ATZ") == 0


def test_running_the_original_command_again_points_at_recover(rig, capsys):
    rig.device.interrupt_at_chunk = 2
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    capsys.readouterr()
    rig.device.interrupt_at_chunk = None
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    assert "--recover" in capsys.readouterr().err


def test_the_recovery_command_keeps_the_options_of_the_run(rig, capsys):
    rig.device.bootloader = (7, 0)
    rig.device.interrupt_at_chunk = 1
    rig.answers = ["flash"]
    assert rig.run("update", "FILE", "--execute", "--force", "--chunk-size", "512", "--baud", "38400") == 1
    argv = recovery_argv(capsys.readouterr().err)
    assert argv == ["update", str(rig.path), "--port", PORT, "--baud", "38400", "--chunk-size", "512", "--force",
                    "--recover", "--execute"]


def test_advice_says_to_fetch_the_file_again_if_it_fails_twice(rig, capsys):
    rig.device.nack[0x31] = (1, 0x50)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "authentication error" in err and "download it again" in err


def signal_at_chunk(device, number, signum):
    original = device._chunk

    def chunk(data):
        if int.from_bytes(data[:2], "big") == number:
            import os
            os.kill(os.getpid(), signum)
        original(data)

    device._chunk = chunk


@pytest.mark.parametrize("name", ["SIGTERM", "SIGHUP"])
def test_signal_during_an_upload_is_handled_like_ctrl_c(rig, capsys, name):
    signum = getattr(signal, name)
    before = signal.getsignal(signum)
    signal_at_chunk(rig.device, 2, signum)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "interrupted" in err and name in err and RECOVER in err
    assert recovery_argv(err)[:4] == ["update", str(rig.path), "--port", PORT]
    assert 0x02 not in rig.device.commands and rig.device.closed
    assert rig.device.chunk_writes <= 3 and not rig.device.firmware_valid
    assert signal.getsignal(signum) is before


@pytest.mark.parametrize("name", ["SIGTERM", "SIGHUP"])
def test_signal_before_the_upload_restarts_the_adapter_and_says_so(rig, capsys, name):
    import os
    signum = getattr(signal, name)
    on_command(rig.device, 0x0A, lambda: os.kill(os.getpid(), signum))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 128 + signum
    err = capsys.readouterr().err
    assert name in err and "Nothing was written" in err and MAYBE_IN_BOOTLOADER not in err
    assert 0x30 not in rig.device.commands and rig.device.commands[-1] == 0x02 and rig.device.closed


def test_sighup_that_was_ignored_at_start_stays_ignored(rig, capsys):
    before = signal.signal(signal.SIGHUP, signal.SIG_IGN)
    try:
        signal_at_chunk(rig.device, 2, signal.SIGHUP)
        assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
        assert signal.getsignal(signal.SIGHUP) is signal.SIG_IGN
    finally:
        signal.signal(signal.SIGHUP, before)
    assert "confirms the firmware is valid" in capsys.readouterr().out


def test_stop_with_the_terminal_gone_still_closes_the_port(rig, monkeypatch):
    class Gone:
        def write(self, text):
            raise OSError(5, "Input/output error")

        def flush(self):
            raise OSError(5, "Input/output error")

    original = rig.device._chunk

    def chunk(data):
        if int.from_bytes(data[:2], "big") == 2:
            import os
            monkeypatch.setattr(s.sys, "stdout", Gone())
            monkeypatch.setattr(s.sys, "stderr", Gone())
            os.kill(os.getpid(), signal.SIGHUP)
        original(data)

    rig.device._chunk = chunk
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    assert rig.device.closed and 0x02 not in rig.device.commands


def test_ctrl_c_after_a_verified_flash_says_the_firmware_is_in_and_what_to_do(rig, capsys):
    on_command(rig.device, 0x02, lambda: interrupt() if rig.device.images else None)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 130
    out, err = capsys.readouterr()
    assert "confirms the firmware is valid" in out
    assert "written and verified" in err and "replug" in err and "info" in err
    assert RECOVER not in err and rig.device.firmware_valid and rig.device.closed


def test_ctrl_c_while_waiting_for_the_new_firmware_says_the_same(rig, capsys, monkeypatch):
    sleep = s._sleep

    def waiting(seconds):
        if seconds == 1.5:
            raise KeyboardInterrupt
        sleep(seconds)

    monkeypatch.setattr(s, "_sleep", waiting)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 130
    err = capsys.readouterr().err
    assert "written and verified" in err and RECOVER not in err


def test_second_ctrl_c_during_the_reset_after_the_first_is_not_silent(rig, capsys, monkeypatch):
    sleep = s._sleep

    def first(seconds):
        if seconds == 0.15:
            raise KeyboardInterrupt
        sleep(seconds)

    monkeypatch.setattr(s, "_sleep", first)
    on_command(rig.device, 0x02, interrupt)
    assert rig.run("info") == 130
    err = capsys.readouterr().err
    assert MAYBE_IN_BOOTLOADER in err and "replug" in err and rig.device.closed
    assert rig.device.mode == "bootloader" and rig.device.firmware_valid


def test_ctrl_c_while_leaving_the_bootloader_after_a_dry_run_is_not_silent(rig, capsys):
    on_command(rig.device, 0x02, interrupt)
    assert rig.run("update", "FILE") == 130
    err = capsys.readouterr().err
    assert MAYBE_IN_BOOTLOADER in err and "Nothing was written" in err


def test_ctrl_c_before_the_adapter_is_reset_says_nothing_was_done(rig, capsys):
    original = rig.device._firmware_byte

    def firmware_byte(byte):
        if byte == 0x0D:
            raise KeyboardInterrupt
        original(byte)

    rig.device._firmware_byte = firmware_byte
    assert rig.run("info") == 130
    err = capsys.readouterr().err
    assert "Nothing was written" in err and MAYBE_IN_BOOTLOADER not in err
    assert rig.untouched() and rig.device.closed


def test_failure_to_enter_the_bootloader_that_cannot_be_undone_is_not_silent(rig, capsys):
    rig.device.lose_request[0x05] = 1000
    rig.device.lose_request[0x02] = 1000
    assert rig.run("info") == 1
    err = capsys.readouterr().err
    assert "SetCommParams" in err and MAYBE_IN_BOOTLOADER in err


# --------------------------------------------------------------------------
# Safety code that no other test reaches (issue 56)

def test_nack_without_exactly_one_error_byte_is_treated_as_unreadable():
    device = FakeDevice()
    firmware = s.parse_firmware(make_file(body=b"\x5A" * 4096))
    boot = connected(device)
    original = device._send
    malformed = []

    def send(command, reply):
        if command == 0x31 and not malformed:
            # The chunk is written and acknowledged, but what arrives is a NACK with two data bytes.
            malformed.append(spec_frame(bytes([0x80 | 0x31, 2, 0x50, 0x00])))
            device.last_reply = reply
            device.rx += malformed[0]
            return
        original(command, reply)

    device._send = send
    boot.upload(firmware)
    assert malformed and bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 4 and device.commands.count(0x01) == 1


def test_nack_with_no_error_byte_never_raises_a_nack_error():
    device = FakeDevice()
    boot = connected(device)
    original = device._packet

    def packet(body):
        if body[0] == 0x0F:
            device.rx += spec_frame(bytes([0x80 | 0x0F, 0]))
            return
        original(body)

    device._packet = packet
    with pytest.raises(s.LinkError):
        boot.firmware_valid()


def test_flood_of_replies_to_other_commands_ends_the_request():
    device = FakeDevice()
    boot = connected(device)
    original = device._packet
    requests = []

    def packet(body):
        if body[0] == 0x07:
            requests.append(body)
            device.rx += spec_frame(bytes([0x40 | 0x06, 2, 4, 4])) * 50
            return
        original(body)

    device._packet = packet
    with pytest.raises(s.LinkError, match="replies to other commands"):
        boot.request(0x07, reply_len=2)
    assert len(requests) == 1


def unplug(device):
    device.mode = "dead"
    device.unplug_raises = True


def unplug_at_reset(device, when=lambda: True):
    """The port fails as the Reset command arrives, so the reset is never carried out."""
    original = device._packet

    def packet(body):
        if body[0] == 0x02 and when():
            unplug(device)
            return
        original(body)

    device._packet = packet


def test_port_error_while_leaving_the_bootloader_is_a_warning_not_a_crash(rig, capsys):
    unplug_at_reset(rig.device)
    assert rig.run("update", "FILE") == 0
    out, err = capsys.readouterr()
    assert MAYBE_IN_BOOTLOADER in err and "replug" in err and "Dry run" in out
    assert rig.device.closed and 0x30 not in rig.device.commands


def test_port_error_in_the_check_after_an_unacknowledged_reset_is_a_warning():
    device = FakeDevice()
    boot = connected(device)
    device.lose_request[0x02] = 1000
    writes = []
    original = device.write

    def write(data):
        if data == b"\r":
            raise OSError(6, "Device not configured")
        writes.append(data)
        original(data)

    device.write = write
    assert s.leave_bootloader(boot) is False
    assert boot.maybe_in_bootloader


def test_port_lost_after_a_verified_update_is_reported_as_a_finished_update(rig, capsys):
    unplug_at_reset(rig.device, when=lambda: bool(rig.device.images))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    out, err = capsys.readouterr()
    assert "confirms the firmware is valid" in out and "lost the serial port" in err
    assert "replug" in out and RECOVER not in err + out
    assert rig.device.firmware_valid and rig.device.closed


def test_set_comm_params_refused_for_another_reason_stops_and_resets():
    device = FakeDevice()
    original = device._packet

    def packet(body):
        if body[0] == 0x05 and device.mode == "bootloader":
            device.commands.append(0x05)
            device._nack(0x05, 0x11)
            return
        original(body)

    device._packet = packet
    boot = s.Bootloader(device, clock=device.clock, sleep=device.sleep)
    with pytest.raises(s.NackError) as caught:
        boot.connect()
    assert caught.value.code == 0x11 and device.commands[-1] == 0x02
    assert not boot.maybe_in_bootloader


def test_refused_upload_whose_reset_is_not_acknowledged_says_to_replug(rig, capsys):
    rig.device.refuse_start_upload = 0xA4
    rig.device.lose_request[0x02] = 1000
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "existing firmware is still valid" in err and MAYBE_IN_BOOTLOADER in err and "replug" in err
    assert RECOVER not in err and "was restarted" not in err


def test_info_that_fails_while_reading_details_leaves_the_bootloader(rig, capsys):
    rig.device.lose_request[0x0A] = 1000
    assert rig.run("info") == 1
    err = capsys.readouterr().err
    assert "GetSerialNumber" in err and MAYBE_IN_BOOTLOADER not in err
    assert rig.device.commands[-1] == 0x02 and rig.device.closed
