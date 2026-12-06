"""What the updater refuses before it sends anything, which port it will talk to, and what it
tells the user when it is stopped.

Everything here runs against the simulated device or against a recorder that stands in for
some other serial device. Nothing opens a real port.
"""

import contextlib
import hashlib
import json
import os
import pathlib
import pty
import shlex
import signal
import subprocess
import sys

import pytest

from test_stnflash import FakeDevice, connected, make_file, s, spec_frame
from test_stnflash_safety import on_command

PORT = "/dev/cu.usbserial-TEST"
CONNECT_FRAME = spec_frame(b"\x03\x00\x00")
IDENTITY_QUERY = b"STDIX\r"
SHORT_IDENTITY_QUERY = b"STI\r"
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
        self.terminal = True
        self.path = tmp_path / "fw.bin"
        monkeypatch.setattr(s, "list_serial_ports", lambda: list(self.ports))
        monkeypatch.setattr(s, "open_port", self._open)
        monkeypatch.setattr(s, "_clock", lambda: self.device.clock())
        monkeypatch.setattr(s, "_sleep", lambda seconds: self.device.sleep(seconds))
        monkeypatch.setattr(s, "keep_awake", contextlib.nullcontext)
        monkeypatch.setattr("builtins.input", self._input)
        monkeypatch.setattr(s, "_is_terminal", lambda: self.terminal)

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


def test_file_with_descriptors_that_is_cut_short_is_refused():
    blob = make_file(descriptors=[(0x00, 1, 0xFF, b"A" * 32), (0x00, 0xFF, 0xFF, b"B" * 48)])
    assert s.parse_firmware(blob).trailing_bytes == 0
    for cut in (1, 16, 47, 48, 60):
        with pytest.raises(s.FirmwareFileError, match="outside the file"):
            s.parse_firmware(blob[:-cut])


def test_bytes_after_the_last_image_are_a_warning_and_are_never_uploaded(rig, capsys):
    images = [(0x00, 1, 0xFF, b"A" * 32), (0x00, 0xFF, 0xFF, b"B" * 48)]
    blob = make_file(descriptors=images) + b"\xEE" * 20
    assert s.parse_firmware(blob).trailing_bytes == 20
    assert rig.run("inspect", "FILE", blob=blob) == 0
    assert "20 bytes after its last image" in capsys.readouterr().out
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    assert "20 bytes after its last image" in capsys.readouterr().out
    assert [bytes(image) for image in rig.device.images] == [b"A" * 32, b"B" * 48]
    assert rig.run("inspect", "FILE", blob=make_file(descriptors=images)) == 0
    assert "after its last image" not in capsys.readouterr().out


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
    assert bytes(rig.device.received) == IDENTITY_QUERY * 2 + SHORT_IDENTITY_QUERY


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
    assert bytes(rig.device.received) == IDENTITY_QUERY * 2 + SHORT_IDENTITY_QUERY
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


def deliver(*signums):
    """Send signals to this process so that they all arrive.

    A signal sent to oneself is handled before `os.kill` returns, so a handler that raises
    would keep the next one from being sent. They are made pending together and then let in,
    as when they arrive at the same moment. Each signal number can be pending only once.
    """
    assert len(set(signums)) == len(signums)
    signal.pthread_sigmask(signal.SIG_BLOCK, signums)
    try:
        for signum in signums:
            os.kill(os.getpid(), signum)
    finally:
        signal.pthread_sigmask(signal.SIG_UNBLOCK, signums)


def signal_at_chunk(device, number, *signums):
    """Deliver signals to this process as the chunk arrives, before it is written."""
    original = device._chunk

    def chunk(data):
        if int.from_bytes(data[:2], "big") == number:
            deliver(*signums)
        original(data)

    device._chunk = chunk


def signal_after(device, command, signum):
    """Deliver a signal once the device has carried out a command and queued its reply."""
    original = device._packet

    def packet(body):
        original(body)
        if body and body[0] == command:
            os.kill(os.getpid(), signum)

    device._packet = packet


def signal_at_close(device, signum):
    original = device.close

    def close():
        os.kill(os.getpid(), signum)
        original()

    device.close = close


def signal_on(device, command, signum, when=lambda: True):
    on_command(device, command, lambda: os.kill(os.getpid(), signum) if when() else None)


class Gone:
    """A terminal that has gone away: every write fails."""

    def write(self, text):
        raise OSError(5, "Input/output error")

    def flush(self):
        raise OSError(5, "Input/output error")

    def isatty(self):
        return False


def lose_terminal_at_chunk(rig, monkeypatch, number, *signums):
    original = rig.device._chunk

    def chunk(data):
        if int.from_bytes(data[:2], "big") == number:
            monkeypatch.setattr(s.sys, "stdout", Gone())
            monkeypatch.setattr(s.sys, "stderr", Gone())
            deliver(*signums)
        original(data)

    rig.device._chunk = chunk


STOPS = ["SIGINT", "SIGTERM", "SIGQUIT"]


@pytest.mark.parametrize("name", STOPS)
def test_signal_during_an_upload_is_handled_like_ctrl_c(rig, capsys, name):
    signum = getattr(signal, name)
    before = signal.getsignal(signum)
    signal_at_chunk(rig.device, 2, signum)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "interrupted" in err and RECOVER in err and (name in err or name == "SIGINT")
    assert recovery_argv(err)[:4] == ["update", str(rig.path), "--port", PORT]
    assert 0x02 not in rig.device.commands and rig.device.closed
    assert rig.device.chunk_writes == 2 and not rig.device.firmware_valid
    assert signal.getsignal(signum) is before


@pytest.mark.parametrize("name", STOPS + ["SIGHUP"])
def test_signal_before_the_upload_restarts_the_adapter_and_says_so(rig, capsys, name):
    signum = getattr(signal, name)
    signal_on(rig.device, 0x0A, signum)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 128 + signum
    err = capsys.readouterr().err
    assert "interrupted" in err and "Nothing was written" in err and MAYBE_IN_BOOTLOADER not in err
    assert 0x30 not in rig.device.commands and rig.device.commands[-1] == 0x02 and rig.device.closed
    assert rig.device.firmware_valid


# A second signal must not cost the user the advice. `uv run` can pass a Ctrl-C on twice.

PAIRS = [(first, second) for first in STOPS for second in STOPS + ["SIGHUP"] if first != second]


@pytest.mark.parametrize("first,second", PAIRS)
def test_two_signals_at_once_during_an_upload_still_give_the_advice(rig, capsys, first, second):
    signal_at_chunk(rig.device, 2, getattr(signal, first), getattr(signal, second))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "interrupted" in err and recovery_argv(err)[0] == "update"
    assert 0x02 not in rig.device.commands and rig.device.closed


@pytest.mark.parametrize("first", STOPS)
@pytest.mark.parametrize("second", STOPS + ["SIGHUP"])
def test_second_signal_while_the_port_is_closed_still_gives_the_advice(rig, capsys, first, second):
    signal_at_chunk(rig.device, 2, getattr(signal, first))
    signal_at_close(rig.device, getattr(signal, second))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "interrupted" in err and recovery_argv(err)[0] == "update"
    assert 0x02 not in rig.device.commands and rig.device.closed


@pytest.mark.parametrize("first,second", PAIRS)
def test_two_signals_at_once_before_the_upload_still_leave_the_bootloader(rig, capsys, first, second):
    on_command(rig.device, 0x0A, lambda: deliver(getattr(signal, first), getattr(signal, second)))
    status = rig.run("update", "FILE", "--sha256", "SHA", "--execute")
    assert status in (128 + getattr(signal, first), 128 + getattr(signal, second))
    err = capsys.readouterr().err
    assert "Nothing was written" in err and MAYBE_IN_BOOTLOADER not in err
    assert rig.device.commands[-1] == 0x02 and 0x30 not in rig.device.commands and rig.device.closed


@pytest.mark.parametrize("second", STOPS + ["SIGHUP"])
def test_second_signal_while_the_advice_is_worked_out_still_gives_it(rig, capsys, second):
    # Stopped after StartUpload and before any chunk is sent, so the tool asks the bootloader
    # whether the old firmware survived. The second signal arrives during that question.
    signal_after(rig.device, 0x30, signal.SIGTERM)
    asked = []
    signal_on(rig.device, 0x0F, getattr(signal, second), when=lambda: bool(rig.device.images))
    on_command(rig.device, 0x0F, lambda: asked.append(len(rig.device.images)))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert asked[-1] == 1 and "SIGTERM" in err and recovery_argv(err)[0] == "update"
    assert rig.device.chunk_writes == 0 and 0x02 not in rig.device.commands and rig.device.closed


@pytest.mark.parametrize("second", STOPS + ["SIGHUP"])
def test_second_signal_while_restoring_untouched_firmware_does_not_stop_the_restart(rig, capsys, second):
    # The upload is refused, the old firmware is intact, and the tool restarts the adapter.
    rig.device.refuse_start_upload = 0xA4
    signal_on(rig.device, 0x30, signal.SIGINT)
    signal_on(rig.device, 0x02, getattr(signal, second))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "existing firmware is still valid" in err and "was restarted" in err
    assert rig.device.commands[-1] == 0x02 and rig.device.firmware_valid and rig.device.closed


@pytest.mark.parametrize("second", STOPS + ["SIGHUP"])
def test_second_signal_while_leaving_the_bootloader_before_the_upload_is_ignored(rig, capsys, second):
    signal_on(rig.device, 0x0A, signal.SIGTERM)
    signal_on(rig.device, 0x02, getattr(signal, second))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 128 + signal.SIGTERM
    err = capsys.readouterr().err
    assert "Nothing was written" in err and MAYBE_IN_BOOTLOADER not in err
    assert rig.device.commands[-1] == 0x02 and 0x30 not in rig.device.commands and rig.device.closed


@pytest.mark.parametrize("second", STOPS + ["SIGHUP"])
def test_signal_while_a_failure_before_the_upload_is_handled_still_leaves_the_bootloader(rig, capsys, second):
    rig.device.lose_request[0x07] = 1000
    signal_on(rig.device, 0x02, getattr(signal, second))
    assert rig.run("info") == 1
    err = capsys.readouterr().err
    assert "GetDevID" in err and MAYBE_IN_BOOTLOADER not in err
    assert rig.device.commands[-1] == 0x02 and rig.device.closed


# A stop after the last chunk is not a failed update.

def after_the_last_chunk(rig):
    return lambda: rig.device.chunk_writes == 4


@pytest.mark.parametrize("first", STOPS)
@pytest.mark.parametrize("second", [None] + STOPS + ["SIGHUP"])
def test_stop_after_the_last_chunk_asks_the_bootloader_and_reports_a_finished_update(rig, capsys, first, second):
    # The first signal arrives with the status question. The second, if any, arrives when the
    # tool asks that question again on its way out.
    pending = [first] + ([second] if second else [])

    def stop():
        if after_the_last_chunk(rig)() and pending:
            os.kill(os.getpid(), getattr(signal, pending.pop(0)))

    on_command(rig.device, 0x0F, stop)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 128 + getattr(signal, first)
    assert pending == []
    err = capsys.readouterr().err
    assert "written and verified" in err and "was restarted" in err
    assert RECOVER not in err and "did not finish" not in err
    assert rig.device.commands[-2:] == [0x0F, 0x02] and rig.device.firmware_valid and rig.device.closed


def test_stop_between_the_status_answer_and_the_reset_reports_a_finished_update(rig, capsys):
    signal_on(rig.device, 0x02, signal.SIGTERM, when=after_the_last_chunk(rig))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 128 + signal.SIGTERM
    err = capsys.readouterr().err
    assert "written and verified" in err and "was restarted" in err and RECOVER not in err
    assert rig.device.commands[-1] == 0x02 and rig.device.firmware_valid


def test_stop_after_the_last_chunk_with_firmware_not_valid_gives_the_recovery_advice(rig, capsys):
    original = rig.device._chunk

    def chunk(data):
        original(data)
        rig.device.firmware_valid = False

    rig.device._chunk = chunk
    signal_on(rig.device, 0x0F, signal.SIGTERM, when=after_the_last_chunk(rig))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert RECOVER in err and "written and verified" not in err and 0x02 not in rig.device.commands


def test_stop_after_the_last_chunk_with_the_port_gone_gives_the_recovery_advice(rig, capsys):
    def stop():
        if after_the_last_chunk(rig)():
            unplug(rig.device)
            raise KeyboardInterrupt

    on_command(rig.device, 0x0F, stop)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert RECOVER in err and "written and verified" not in err


# From StartUpload to the reset, a terminal that goes away does not stop the update (issue 60).

@pytest.mark.parametrize("terminal_gone", [False, True])
@pytest.mark.parametrize("at", [0, 2, 3])
def test_sighup_during_an_upload_lets_it_finish_and_reset(rig, capsys, monkeypatch, terminal_gone, at):
    before = signal.getsignal(signal.SIGHUP)
    if terminal_gone:
        lose_terminal_at_chunk(rig, monkeypatch, at, signal.SIGHUP)
    else:
        signal_at_chunk(rig.device, at, signal.SIGHUP)
    signal_on(rig.device, 0x0F, signal.SIGHUP, when=after_the_last_chunk(rig))
    signal_on(rig.device, 0x02, signal.SIGHUP)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    assert bytes(rig.device.images[0]) == b"\x77" * 4096 and rig.device.firmware_valid
    assert rig.device.commands[-2:] == [0x0F, 0x02] and rig.device.closed
    assert signal.getsignal(signal.SIGHUP) is before
    if not terminal_gone:
        out, err = capsys.readouterr()
        assert "confirms the firmware is valid" in out and "interrupted" not in err


def test_sighup_stops_the_tool_again_once_the_adapter_is_reset(rig, capsys, monkeypatch):
    sleep = s._sleep

    def waiting(seconds):
        if seconds == 1.5:
            os.kill(os.getpid(), signal.SIGHUP)
        sleep(seconds)

    monkeypatch.setattr(s, "_sleep", waiting)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 128 + signal.SIGHUP
    err = capsys.readouterr().err
    assert "written and verified" in err and "was restarted" in err and RECOVER not in err


@pytest.mark.parametrize("name", ["SIGTERM", "SIGINT"])
def test_sigterm_and_ctrl_c_still_stop_an_upload_after_a_sighup(rig, capsys, name):
    signal_at_chunk(rig.device, 1, signal.SIGHUP)
    signal_at_chunk(rig.device, 2, getattr(signal, name))
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    assert RECOVER in capsys.readouterr().err and rig.device.chunk_writes == 2


def test_sighup_that_was_ignored_at_start_stays_ignored(rig, capsys):
    before = signal.signal(signal.SIGHUP, signal.SIG_IGN)
    try:
        signal_on(rig.device, 0x0A, signal.SIGHUP)
        assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
        assert signal.getsignal(signal.SIGHUP) is signal.SIG_IGN
    finally:
        signal.signal(signal.SIGHUP, before)
    assert "confirms the firmware is valid" in capsys.readouterr().out


def test_stop_with_the_terminal_gone_still_closes_the_port(rig, monkeypatch):
    lose_terminal_at_chunk(rig, monkeypatch, 2, signal.SIGTERM)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    assert rig.device.closed and 0x02 not in rig.device.commands


# Output that cannot be printed is never taken for a failure of the port or of the update.

@pytest.mark.parametrize("at", [0, 3])
def test_terminal_gone_during_the_upload_does_not_change_the_result(rig, monkeypatch, at):
    lose_terminal_at_chunk(rig, monkeypatch, at)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    assert bytes(rig.device.images[0]) == b"\x77" * 4096 and rig.device.firmware_valid
    assert rig.device.commands[-2:] == [0x0F, 0x02] and rig.device.closed


def test_terminal_gone_after_the_status_answer_still_resets_and_reports_success(rig, monkeypatch):
    def lose():
        if after_the_last_chunk(rig)():
            monkeypatch.setattr(s.sys, "stdout", Gone())
            monkeypatch.setattr(s.sys, "stderr", Gone())

    on_command(rig.device, 0x0F, lose)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    assert rig.device.commands[-2:] == [0x0F, 0x02] and rig.device.closed


def test_reset_is_sent_before_the_confirmation_is_printed(rig, capsys):
    printed = []
    on_command(rig.device, 0x02, lambda: printed.append(capsys.readouterr().out) if rig.device.images else None)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    assert len(printed) == 1 and "confirms" not in printed[0]
    assert "confirms the firmware is valid" in capsys.readouterr().out


def test_dry_run_with_the_terminal_gone_still_leaves_the_bootloader(rig, monkeypatch):
    def lose():
        monkeypatch.setattr(s.sys, "stdout", Gone())
        monkeypatch.setattr(s.sys, "stderr", Gone())

    on_command(rig.device, 0x06, lose)
    assert rig.run("update", "FILE") == 0
    assert 0x30 not in rig.device.commands and rig.device.commands[-1] == 0x02 and rig.device.closed


def test_signal_at_the_confirmation_question_stops_before_the_port_is_opened(rig, capsys, monkeypatch):
    def asked(prompt=""):
        os.kill(os.getpid(), signal.SIGTERM)
        return "flash"

    monkeypatch.setattr("builtins.input", asked)
    assert rig.run("update", "FILE", "--execute") == 128 + signal.SIGTERM
    err = capsys.readouterr().err
    assert "Nothing was sent" in err and "SIGTERM" in err and rig.opened == []


def test_handlers_are_put_back_and_one_that_python_did_not_set_does_not_break_that(monkeypatch):
    before = {name: signal.getsignal(getattr(signal, name)) for name in s.StopSignals.NAMES}
    real = signal.signal
    installs = []

    def set_handler(signum, handler):
        previous = real(signum, handler)
        if signum == signal.SIGTERM and not installs:
            installs.append(previous)
            return None  # what Python reports for a handler installed from C
        return previous

    monkeypatch.setattr(s.signal, "signal", set_handler)
    stops = s.StopSignals()
    with stops.installed():
        assert signal.getsignal(signal.SIGHUP) == stops._handle
    monkeypatch.undo()
    assert signal.getsignal(signal.SIGTERM) is signal.SIG_DFL
    real(signal.SIGTERM, installs[0])
    assert {name: signal.getsignal(getattr(signal, name)) for name in s.StopSignals.NAMES} == before


def test_only_the_first_signal_raises():
    stops = s.StopSignals()
    with pytest.raises(s.Interrupted) as caught:
        stops._handle(signal.SIGTERM, None)
    assert caught.value.signum == signal.SIGTERM
    for signum in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM, signal.SIGQUIT):
        stops._handle(signum, None)

    stops = s.StopSignals()
    with stops.finishing_upload():
        stops._handle(signal.SIGHUP, None)
        assert not stops.stopped
    with pytest.raises(s.Interrupted):
        stops._handle(signal.SIGHUP, None)


def test_ctrl_c_after_a_verified_flash_says_the_firmware_is_in_and_what_to_do(rig, capsys):
    on_command(rig.device, 0x02, lambda: interrupt() if rig.device.images else None)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 130
    err = capsys.readouterr().err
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


def test_unconfirmed_reset_before_the_upload_is_reported_once(rig, capsys):
    rig.device.lose_request[0x02] = 1000
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute",
                   blob=make_file(device_ids=(0x2230,), body=b"\x77" * 64)) == 1
    err = capsys.readouterr().err
    assert "nothing written" in err and err.count(MAYBE_IN_BOOTLOADER) == 1
    assert rig.run("update", "FILE") == 1
    capsys.readouterr()
    rig.device.lose_request.clear()
    rig.device._restart()
    rig.device.sleep(1.0)
    rig.device.lose_request[0x02] = 1000
    assert rig.run("info") == 0
    assert capsys.readouterr().err.count(MAYBE_IN_BOOTLOADER) == 1


# --------------------------------------------------------------------------
# First contact with firmware that echoes, which is how an adapter starts

def test_the_simulated_firmware_echoes_until_told_not_to():
    device = FakeDevice()
    device.write(b"STDIX\r")
    assert bytes(device.rx).startswith(b"STDIX\rDevice:")
    assert s.firmware_command(device, "ATE0") == "OK"
    device.rx.clear()
    device.write(b"STDIX\r")
    assert bytes(device.rx).startswith(b"Device:")
    device.write(b"ATZ\r")
    assert device.echo


@pytest.mark.parametrize("echo", [True, False])
def test_info_and_a_full_update_with_and_without_echo(rig, capsys, echo):
    rig.device.echo = echo
    assert rig.run("info") == 0
    out = capsys.readouterr().out
    assert "Firmware reports:\nDevice:       OBDLink EX r2.7.1\nFirmware:     STN2232 v5.10.3\n" in out
    rig.device.sleep(1.0)
    rig.device.write(b"\r")
    rig.device.echo = echo
    rig.device.firmware_version = "5.13.1"
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    out = capsys.readouterr().out
    assert "confirms the firmware is valid" in out
    assert "New firmware reports:\nDevice:       OBDLink EX r2.7.1\nFirmware:     STN2232 v5.13.1\n" in out
    assert bytes(rig.device.images[0]) == b"\x77" * 4096


def test_what_the_firmware_is_sent_on_a_normal_run_and_in_which_order(rig):
    assert rig.run("update", "FILE") == 0
    lines = rig.device.lines
    assert len(lines) == 3 and lines[0] == b"STDIX" and lines[2] == b"ATZ"
    # The Connect packets of the first probe reach the firmware as text, and `??` ends that line.
    probe, tail = lines[1][:-2], lines[1][-2:]
    assert tail == b"??" and probe and probe.replace(CONNECT_FRAME, b"") == b""
    rig.device.sleep(1.0)
    rig.device.write(b"\r")
    assert rig.device.lines[3:] == [b""]


# --------------------------------------------------------------------------
# Firmware that answers but does not know the first identity query

def test_adapter_without_stdix_is_identified_through_sti(rig, capsys):
    rig.device.knows_stdix = False
    assert rig.run("info") == 0
    out = capsys.readouterr().out
    assert "Firmware reports:\nSTN2232 v5.10.3" in out and "0x2232" in out
    assert rig.device.lines[:3] == [b"STDIX", b"STDIX", b"STI"]
    assert rig.device.lines.count(b"ATZ") == 1


def test_device_that_knows_neither_identity_query_is_refused(rig, capsys):
    rig.device.knows_stdix = False
    original = rig.device._firmware_byte

    def firmware_byte(byte):
        if byte == 0x0D and bytes(rig.device.line) == b"STI":
            rig.device.line += b"X"  # the device takes it for a command it does not know
        original(byte)

    rig.device._firmware_byte = firmware_byte
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute", "--force") == 1
    assert "not an STN" in capsys.readouterr().err
    assert rig.device.lines == [b"STDIX", b"STDIX", b"STIX"] and rig.device.commands == []


# --------------------------------------------------------------------------
# The confirmation needs a terminal

@pytest.mark.parametrize("extra", [(), ("--force",)])
def test_unpinned_flash_without_a_terminal_is_refused_without_asking(rig, capsys, extra):
    rig.terminal = False
    rig.answers = ["flash"]
    assert rig.run("update", "FILE", "--execute", *extra) == 1
    err = capsys.readouterr().err
    assert "--sha256" in err and "no terminal" in err and "nothing was sent" in err
    assert rig.prompts == [] and rig.opened == []


def test_pinned_flash_and_dry_run_need_no_terminal(rig):
    rig.terminal = False
    assert rig.run("update", "FILE") == 0
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    assert rig.prompts == []


def test_sha256_is_accepted_with_surrounding_whitespace(rig):
    rig.run("inspect", "FILE")
    digest = hashlib.sha256(rig.path.read_bytes()).hexdigest()
    assert rig.run("update", "FILE", "--sha256", f"  {digest}\n", "--execute") == 0
    assert rig.prompts == []


# --------------------------------------------------------------------------
# Once a chunk has been sent, the adapter is never restarted on the strength of "valid"

def signal_once_chunk_0_is_written(device, signum):
    original = device._chunk

    def chunk(data):
        original(data)
        if int.from_bytes(data[:2], "big") == 0:
            os.kill(os.getpid(), signum)

    device._chunk = chunk


@pytest.mark.parametrize("size", [1024, 4096])
def test_stop_after_chunk_0_was_written_but_before_its_reply_gives_the_recovery_advice(rig, capsys, size):
    signal_once_chunk_0_is_written(rig.device, signal.SIGTERM)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute", blob=make_file(body=b"\x77" * size)) == 1
    err = capsys.readouterr().err
    assert rig.device.chunk_writes == 1 and rig.device.firmware_valid == (size == 1024)
    assert RECOVER in err and "Nothing was written" not in err and "No chunk was sent" not in err
    assert 0x02 not in rig.device.commands and rig.device.commands.count(0x0F) == 1


@pytest.mark.parametrize("size", [1024, 4096])
def test_lost_reply_to_chunk_0_gives_the_recovery_advice(rig, capsys, size):
    rig.device.lose_reply[0x31] = 1
    rig.device.lose_request[0x01] = 1000
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute", blob=make_file(body=b"\x77" * size)) == 1
    err = capsys.readouterr().err
    assert rig.device.chunk_writes == 1 and rig.device.firmware_valid == (size == 1024)
    assert "SendChunk" in err and RECOVER in err
    assert "Nothing was written" not in err and "No chunk was sent" not in err
    assert 0x02 not in rig.device.commands and rig.device.commands.count(0x0F) == 1


def test_chunk_sent_is_set_before_the_first_chunk_is_written():
    device = FakeDevice()
    boot = connected(device)
    seen = []
    original = device._chunk

    def chunk(data):
        seen.append((boot.chunk_sent, boot.chunks_acknowledged))
        original(data)

    device._chunk = chunk
    assert not boot.chunk_sent
    boot.upload(s.parse_firmware(make_file(body=b"\x00" * 2048)))
    assert seen == [(True, 0), (True, 1)] and boot.upload_complete


def test_refused_start_upload_says_what_is_known_not_that_nothing_was_written(rig, capsys):
    rig.device.refuse_start_upload = 0xA4
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "No chunk was sent" in err and "existing firmware is still valid" in err and "was restarted" in err
    assert "Nothing was written" not in err and rig.device.commands[-1] == 0x02


def test_stop_in_the_progress_report_of_the_last_chunk_is_a_finished_update(rig, capsys, monkeypatch):
    def printer():
        def show(image, done, total):
            if done == total:
                os.kill(os.getpid(), signal.SIGTERM)
        return show

    monkeypatch.setattr(s, "_progress_printer", printer)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 128 + signal.SIGTERM
    err = capsys.readouterr().err
    assert "written and verified" in err and "was restarted" in err and RECOVER not in err
    assert rig.device.commands[-2:] == [0x0F, 0x02] and rig.device.firmware_valid


def test_upload_is_complete_only_after_the_last_chunk_of_the_last_image():
    device = FakeDevice()
    boot = connected(device)
    firmware = s.parse_firmware(make_file(descriptors=[(0x00, 1, 0xFF, b"A" * 32), (0x00, 0xFF, 0xFF, b"B" * 48)]))
    seen = []
    boot.upload(firmware, chunk_size=16, progress=lambda image, done, total: seen.append(boot.upload_complete))
    assert seen == [False, False, False, False, True]


# --------------------------------------------------------------------------
# A failure of the port says where the adapter is, and only a port failure is called one

def test_port_failure_before_anything_is_sent_says_nothing_was_written(rig, capsys):
    unplug(rig.device)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    assert "serial port failure" in err and "Nothing was written to the adapter." in err
    assert MAYBE_IN_BOOTLOADER not in err and rig.device.closed


def test_port_failure_inside_the_bootloader_before_the_upload_says_to_replug(rig, capsys):
    on_command(rig.device, 0x0A, lambda: unplug(rig.device))
    assert rig.run("info") == 1
    err = capsys.readouterr().err
    assert "serial port failure" in err and err.count(MAYBE_IN_BOOTLOADER) == 1 and "replug" in err


def stdout_gone(monkeypatch):
    monkeypatch.setattr(s.sys, "stdout", Gone())


def test_pinned_flash_with_no_terminal_from_the_start_completes(rig, capsys, monkeypatch):
    rig.terminal = False
    stdout_gone(monkeypatch)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    assert capsys.readouterr().err == ""
    assert bytes(rig.device.images[0]) == b"\x77" * 4096 and rig.device.commands[-2:] == [0x0F, 0x02]


def test_confirmation_that_cannot_be_printed_is_not_a_port_failure_and_flashes_nothing(rig, capsys, monkeypatch):
    rig.answers = ["flash"]
    stdout_gone(monkeypatch)
    assert rig.run("update", "FILE", "--execute") == 1
    err = capsys.readouterr().err
    assert "could not be shown" in err and "nothing was sent" in err and "serial port" not in err
    assert rig.opened == [] and rig.prompts == []


def test_inspect_that_cannot_print_fails_without_blaming_the_port(rig, capsys, monkeypatch):
    stdout_gone(monkeypatch)
    assert rig.run("inspect", "FILE") == 1
    err = capsys.readouterr().err
    assert "error" in err and "serial port" not in err


def test_flash_with_stdout_closed_exits_with_status_0(tmp_path):
    """In a child process, because the status is decided when the interpreter flushes at exit."""
    tests = pathlib.Path(__file__).resolve().parent
    result = tmp_path / "result.json"
    script = tmp_path / "child.py"
    script.write_text(f"""
import contextlib, hashlib, json, sys
sys.path.insert(0, {str(tests)!r})
from test_stnflash import FakeDevice, make_file, s

device = FakeDevice()
s.open_port = lambda path, baud=115200: device
s.find_port = lambda requested: "fake"
s._clock, s._sleep, s.keep_awake = device.clock, device.sleep, contextlib.nullcontext
blob = make_file(body=bytes([0x77]) * 4096)
path = {str(tmp_path / "fw.bin")!r}
with open(path, "wb") as handle:
    handle.write(blob)
sys.stdin.readline()  # wait until the reader of stdout is gone
code = s.main(["update", path, "--sha256", hashlib.sha256(blob).hexdigest(), "--execute"])
with open({str(result)!r}, "w") as handle:
    json.dump({{"code": code, "valid": device.firmware_valid, "last": device.commands[-2:]}}, handle)
sys.exit(code)
""")
    child = subprocess.Popen([sys.executable, str(script)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE)
    child.stdout.close()
    child.stdin.write(b"\n")
    child.stdin.close()
    err = child.stderr.read().decode()
    assert child.wait(timeout=60) == 0, err
    assert json.loads(result.read_text()) == {"code": 0, "valid": True, "last": [0x0F, 0x02]}
    assert "Exception ignored" not in err and "BrokenPipe" not in err


def test_is_terminal_needs_both_input_and_output_to_be_terminals(monkeypatch, tmp_path):
    master, slave = pty.openpty()
    try:
        terminal_in, terminal_out = os.fdopen(os.dup(slave), "r"), os.fdopen(os.dup(slave), "w")
        with open(os.devnull) as file_in, open(tmp_path / "out.txt", "w") as file_out, terminal_in, terminal_out:
            for stdin, stdout, expected in [(terminal_in, terminal_out, True), (terminal_in, file_out, False),
                                            (file_in, terminal_out, False), (file_in, file_out, False)]:
                monkeypatch.setattr(s.sys, "stdin", stdin)
                monkeypatch.setattr(s.sys, "stdout", stdout)
                assert s._is_terminal() is expected
            monkeypatch.undo()
    finally:
        os.close(master)
        os.close(slave)


# --------------------------------------------------------------------------
# The recovery command works from any directory, and is kept in a file after a hangup

def test_recovery_command_uses_absolute_paths_away_from_the_repository(rig, capsys, monkeypatch, tmp_path):
    rig.run("inspect", "FILE")
    capsys.readouterr()
    monkeypatch.chdir(tmp_path)
    rig.device.interrupt_at_chunk = 1
    assert s.main(["update", "fw.bin", "--sha256", hashlib.sha256(rig.path.read_bytes()).hexdigest(),
                   "--execute"]) == 1
    line = [line.strip() for line in capsys.readouterr().err.splitlines() if line.startswith("    ")][0]
    words = shlex.split(line)
    assert os.path.isabs(words[2]) and os.path.samefile(words[2], s.__file__)
    assert os.path.isabs(words[4]) and os.path.samefile(words[4], rig.path)


def test_recovery_command_keeps_a_short_script_path_inside_the_repository(rig, capsys, monkeypatch):
    monkeypatch.chdir(pathlib.Path(s.__file__).resolve().parent.parent)
    rig.device.interrupt_at_chunk = 1
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    line = [line.strip() for line in capsys.readouterr().err.splitlines() if line.startswith("    ")][0]
    assert shlex.split(line)[2] == os.path.join("tools", "stnflash.py")


def note_file(rig):
    return pathlib.Path(str(rig.path) + ".stnflash.txt")


def test_advice_after_a_hangup_is_also_written_next_to_the_firmware_file(rig, capsys):
    signal_at_chunk(rig.device, 1, signal.SIGHUP)
    signal_at_chunk(rig.device, 2, signal.SIGTERM)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    err = capsys.readouterr().err
    note = note_file(rig).read_text()
    assert RECOVER in note and recovery_argv(note) == recovery_argv(err)


def test_failure_after_a_hangup_is_also_written_next_to_the_firmware_file(rig, capsys):
    signal_at_chunk(rig.device, 1, signal.SIGHUP)
    rig.device.nack[0x31] = (2, 0x80)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    assert RECOVER in note_file(rig).read_text()


def test_result_of_an_update_that_finished_after_a_hangup_is_written_next_to_the_firmware_file(rig):
    signal_at_chunk(rig.device, 1, signal.SIGHUP)
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    note = note_file(rig).read_text()
    assert "confirms the firmware is valid" in note and "was restarted" in note and RECOVER not in note


def test_no_file_is_written_when_the_terminal_stayed(rig):
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 0
    rig.device.sleep(1.0)
    rig.device.write(b"\r")
    rig.device.interrupt_at_chunk = 1
    assert rig.run("update", "FILE", "--sha256", "SHA", "--execute") == 1
    assert not note_file(rig).exists()
