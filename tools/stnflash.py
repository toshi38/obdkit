#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.10"
# dependencies = ["pyserial>=3.5"]
# ///
"""Firmware updater for OBDLink / STN devices over a serial port.

Speaks the STN bootloader protocol (see docs/firmware-update.md).

    stnflash.py inspect FILE.bin            parse a firmware file, no device needed
    stnflash.py info [--port DEV]           read device details, in firmware and in bootloader
    stnflash.py update FILE.bin [--port DEV] [--execute]

`update` is a dry run unless --execute is given: it enters the bootloader,
checks that the file fits the device, then resets the device without writing.
"""

from __future__ import annotations

import argparse
import contextlib
import glob
import os
import subprocess
import sys
import time
from dataclasses import dataclass

try:
    import termios
    PORT_ERRORS: tuple = (OSError, termios.error)
except ImportError:
    PORT_ERRORS = (OSError,)

STX, ETX, DLE = 0x55, 0x04, 0x05

CMD_RESEND_LAST = 0x01
CMD_RESET = 0x02
CMD_CONNECT = 0x03
CMD_SET_COMM_PARAMS = 0x05
CMD_GET_VERSION = 0x06
CMD_GET_DEV_ID = 0x07
CMD_GET_HW_REV = 0x08
CMD_GET_SERIAL = 0x0A
CMD_GET_DEVICE_NAME = 0x0B
CMD_GET_DEVICE_NAME_EX = 0x0D
CMD_GET_FW_STATUS = 0x0F
CMD_GET_ASSEMBLY_REV = 0x22
CMD_GET_MIN_FW_VER = 0x2E
CMD_START_UPLOAD = 0x30
CMD_SEND_CHUNK = 0x31

COMMAND_NAMES = {
    0x01: "ResendLast", 0x02: "Reset", 0x03: "Connect", 0x05: "SetCommParams",
    0x06: "GetVersion", 0x07: "GetDevID", 0x08: "GetHWRev", 0x0A: "GetSerialNumber",
    0x0B: "GetDeviceName", 0x0D: "GetDeviceNameEx", 0x0F: "GetFWStatus",
    0x22: "GetAssemblyRev", 0x2E: "GetMinFwVer", 0x30: "StartUpload", 0x31: "SendChunk",
}

ERR_CRC = 0x01
ERR_UNKNOWN_COMMAND = 0x10
ERR_VERIFICATION = 0x90

ERROR_NAMES = {
    0x01: "CRC error", 0x02: "received packet too long", 0x10: "unknown command",
    0x11: "invalid command format", 0x30: "sequence error", 0x50: "authentication error",
    0x80: "programming error", 0x90: "verification error", 0xA4: "firmware version error",
}

IMAGE_NORMAL, IMAGE_TOLERATE_ERRORS, IMAGE_VALIDATION = 0x00, 0x01, 0x10
IMAGE_TYPE_NAMES = {0x00: "normal", 0x01: "normal, tolerate errors", 0x10: "validation"}

UPLOAD_MODE_DEFAULT = 0x01
REQUEST_RETRIES = 5
STALE_REPLY_LIMIT = 8
CHUNK_ALIGNMENT = 16
DEFAULT_CHUNK_SIZE = 1024
FIRMWARE_BAUD = 115200
SUPPORTED_BOOTLOADER_MAJORS = (2, 3, 4)


class StnError(Exception):
    """Any failure this tool reports to the user."""


class FirmwareFileError(StnError):
    pass


class ConnectError(StnError):
    pass


class LinkError(StnError):
    """The device did not answer, or its answer could not be read."""


class NackError(StnError):
    def __init__(self, command: int, code: int):
        self.command = command
        self.code = code
        name = COMMAND_NAMES.get(command, f"0x{command:02X}")
        text = ERROR_NAMES.get(code, "unrecognised error")
        super().__init__(f"{name} rejected by bootloader: {text} (0x{code:02X})")


# --------------------------------------------------------------------------
# Framing

def crc16(data: bytes, crc: int = 0) -> int:
    """CRC-16/XMODEM: poly 0x1021, init 0, no reflection."""
    for byte in data:
        x = ((crc >> 8) ^ byte) & 0xFF
        x ^= x >> 4
        crc = ((crc << 8) ^ (x << 12) ^ (x << 5) ^ x) & 0xFFFF
    return crc


def stuff(data: bytes) -> bytes:
    out = bytearray()
    for byte in data:
        if byte in (STX, ETX, DLE):
            out.append(DLE)
        out.append(byte)
    return bytes(out)


def encode_frame(command: int, data: bytes = b"") -> bytes:
    """<STX><STX> stuffed(<cmd><len hi><len lo><data><crc hi><crc lo>) <ETX>."""
    if len(data) > 0xFFFF:
        raise ValueError("command payload too long")
    body = bytes([command, len(data) >> 8, len(data) & 0xFF]) + data
    body += crc16(body).to_bytes(2, "big")
    return bytes([STX, STX]) + stuff(body) + bytes([ETX])


class FrameScanner:
    """Pulls unstuffed frame bodies out of a byte stream, ignoring other bytes."""

    def __init__(self) -> None:
        self._stx = 0
        self._in_frame = False
        self._escaped = False
        self._body = bytearray()

    def feed(self, byte: int) -> bytes | None:
        """Take one byte. Returns a frame body (still carrying its CRC) when one ends."""
        if not self._in_frame:
            if byte == STX:
                self._stx += 1
                return None
            if self._stx < 2:
                self._stx = 0
                return None
            self._in_frame = True
            self._escaped = False
            self._body.clear()
        if self._escaped:
            self._body.append(byte)
            self._escaped = False
        elif byte == DLE:
            self._escaped = True
        elif byte == ETX:
            self._in_frame = False
            self._stx = 0
            return bytes(self._body)
        elif byte == STX:
            self._in_frame = False
            self._stx = 1
        else:
            self._body.append(byte)
        return None


@dataclass(frozen=True)
class Response:
    ack: bool
    command: int
    data: bytes


def decode_response(body: bytes) -> Response | None:
    """Decode an unstuffed frame body. Returns None if it is not a valid response."""
    if len(body) < 4 or crc16(body) != 0:
        return None
    flags = body[0] & 0xC0
    if flags not in (0x40, 0x80):
        return None
    data = body[2:-2]
    if body[1] != len(data):
        return None
    return Response(ack=flags == 0x40, command=body[0] & 0x3F, data=data)


# --------------------------------------------------------------------------
# Firmware file

@dataclass(frozen=True)
class FirmwareImage:
    index: int
    type: int
    offset: int
    data: bytes
    next_index: int | None
    error_index: int | None


@dataclass(frozen=True)
class FirmwareFile:
    device_ids: tuple[int, ...]
    images: tuple[FirmwareImage, ...]

    def supports(self, device_id: int) -> bool:
        return device_id in self.device_ids


def parse_firmware(blob: bytes) -> FirmwareFile:
    if not blob.startswith(b"STNFWv"):
        raise FirmwareFileError("not an STN firmware file (no STNFWv signature)")
    if blob[6:8] != b"05":
        raise FirmwareFileError(f"unsupported firmware file version {blob[6:8]!r}, only 05 is known")

    pos = 8

    def take(count: int) -> bytes:
        nonlocal pos
        if pos + count > len(blob):
            raise FirmwareFileError("file ends inside its header")
        piece = blob[pos:pos + count]
        pos += count
        return piece

    id_count = take(1)[0]
    if id_count == 0:
        raise FirmwareFileError("file lists no device IDs")
    device_ids = tuple(int.from_bytes(take(2), "big") for _ in range(id_count))

    descriptors = []
    for _ in range(take(1)[0]):
        raw = take(12)
        descriptors.append((raw[0], raw[2], raw[3],
                            int.from_bytes(raw[4:8], "big"), int.from_bytes(raw[8:12], "big")))
    header_end = pos
    if not descriptors:
        descriptors = [(IMAGE_NORMAL, 0xFF, 0xFF, header_end, len(blob) - header_end)]

    def link(image: int, name: str, value: int) -> int | None:
        if value == 0xFF:
            return None
        if value >= len(descriptors):
            raise FirmwareFileError(f"image {image} {name} link points at missing image {value}")
        return value

    images = []
    for index, (kind, nxt, err, offset, size) in enumerate(descriptors):
        if kind not in IMAGE_TYPE_NAMES:
            raise FirmwareFileError(f"image {index} has unknown type 0x{kind:02X}")
        if size == 0:
            raise FirmwareFileError(f"image {index} is empty")
        if size > 0xFFFFFF:
            raise FirmwareFileError(f"image {index} is too large for StartUpload ({size} bytes)")
        if offset < header_end or offset + size > len(blob):
            raise FirmwareFileError(f"image {index} lies outside the file body")
        images.append(FirmwareImage(
            index=index, type=kind, offset=offset, data=blob[offset:offset + size],
            next_index=link(index, "next", nxt),
            error_index=link(index, "error", err) if kind == IMAGE_VALIDATION else None))

    _reject_cycles(images)
    return FirmwareFile(device_ids=device_ids, images=tuple(images))


def _reject_cycles(images: list[FirmwareImage]) -> None:
    state = [0] * len(images)

    def visit(index: int) -> None:
        if state[index] == 2:
            return
        if state[index] == 1:
            raise FirmwareFileError(f"image chain loops back to image {index}")
        state[index] = 1
        for nxt in (images[index].next_index, images[index].error_index):
            if nxt is not None:
                visit(nxt)
        state[index] = 2

    visit(0)




# --------------------------------------------------------------------------
# Bootloader client

def _clock() -> float:
    return time.monotonic()


def _sleep(seconds: float) -> None:
    time.sleep(seconds)


@dataclass(frozen=True)
class DeviceInfo:
    bootloader_version: tuple[int, int]
    device_id: int
    device_name: str
    revision: str
    serial_number: str
    firmware_valid: bool
    min_firmware_version: str | None = None


_GARBLED = object()


class Bootloader:
    """Talks to an STN bootloader over a pyserial-like port (write, read, timeout)."""

    def __init__(self, port, log=lambda message: None, clock=None, sleep=None):
        self.port = port
        self.log = log
        self._clock = clock or _clock
        self._sleep = sleep or _sleep
        self._scanner = FrameScanner()
        self._pending = bytearray()
        self.chunks_acknowledged = 0

    # ---- link

    def _discard_input(self) -> None:
        self.port.reset_input_buffer()
        self._pending.clear()
        self._scanner = FrameScanner()

    def _read_frame(self, deadline: float):
        """Next frame before the deadline: a Response, _GARBLED for an undecodable frame, or None."""
        while True:
            while self._pending:
                body = self._scanner.feed(self._pending.pop(0))
                if body is not None:
                    response = decode_response(body)
                    if response is None:
                        self.log(f"unreadable frame {body.hex()}")
                        return _GARBLED
                    return response
            if self._clock() >= deadline:
                return None
            self._pending += self.port.read(256)

    def request(self, command: int, data: bytes = b"", *, timeout: float = 2.0, reply_len=0,
                accept=None, retries: int = REQUEST_RETRIES, can_resend_last: bool = True) -> bytes:
        """Send a command and return the ACK payload.

        reply_len is the exact ACK payload length, or a predicate on it. accept, when given,
        must approve the payload; a reply it turns down is treated as belonging to an earlier
        command. Recovery: a CRC NACK sends the packet again (a NACKed ResendLast is first
        repeated once). An unreadable or missing reply
        sends ResendLast, so a command the device already executed is not executed twice. If
        ResendLast only brings back an earlier command's reply, the device never received the
        packet and it is sent again.
        """
        name = COMMAND_NAMES.get(command, f"0x{command:02X}")
        length_ok = reply_len if callable(reply_len) else (lambda n: n == reply_len)
        packet = encode_frame(command, data)
        resend_last = False
        crc_nacks_to_resend_last = 0
        retries_left = retries
        stale_left = STALE_REPLY_LIMIT
        while True:
            if not resend_last:
                self._discard_input()
            self.port.write(encode_frame(CMD_RESEND_LAST) if resend_last else packet)
            sent_resend_last = resend_last
            saw_other_reply = False
            deadline = self._clock() + timeout
            while True:
                response = self._read_frame(deadline)
                if response is None:
                    failure = f"no answer within {timeout:.1f} s"
                    resend_last = can_resend_last and not (sent_resend_last and saw_other_reply)
                    break
                garbled = response is _GARBLED
                if not garbled and not response.ack:
                    if len(response.data) != 1:
                        garbled = True
                    elif response.command in (0, command):
                        code = response.data[0]
                        if code != ERR_CRC:
                            raise NackError(command, code)
                        failure = "bootloader reported a CRC error"
                        # A corrupted ResendLast is repeated once. If that is NACKed too, the
                        # device is replaying a NACK for the packet itself, so send the packet.
                        if sent_resend_last and crc_nacks_to_resend_last == 0:
                            crc_nacks_to_resend_last = 1
                            resend_last = True
                        else:
                            crc_nacks_to_resend_last = 0
                            resend_last = False
                        break
                elif not garbled and response.command == command:
                    if not length_ok(len(response.data)):
                        garbled = True
                    elif accept is None or accept(response.data):
                        return response.data
                if garbled:
                    failure = "the reply could not be read"
                    resend_last = can_resend_last
                    break
                saw_other_reply = True
                if stale_left == 0:
                    raise LinkError(f"{name}: only replies to other commands arrived")
                stale_left -= 1
            if retries_left == 0:
                raise LinkError(f"{name}: {failure}")
            retries_left -= 1
            self.log(f"{name}: {failure}; retrying with {'ResendLast' if resend_last else 'the same packet'}")

    # ---- session

    def _poll_connect(self, duration: float, interval: float = 0.025) -> bool:
        frame = encode_frame(CMD_CONNECT)
        deadline = self._clock() + duration
        next_send = self._clock()
        while self._clock() < deadline:
            if self._clock() >= next_send:
                self.port.write(frame)
                next_send = self._clock() + interval
            response = self._read_frame(min(deadline, next_send))
            if isinstance(response, Response) and response.ack and response.command == CMD_CONNECT:
                return True
        return False

    def _clear_firmware_input(self) -> None:
        """Make the firmware finish whatever is on its input line, so ATZ is read as a command."""
        for _ in range(3):
            self.port.write(b"??\r")
            heard = b""
            deadline = self._clock() + 0.2
            while self._clock() < deadline and b">" not in heard:
                heard += self.port.read(64)
            if b">" in heard:
                break
        self._discard_input()

    def connect(self, resets: int = 3) -> None:
        """Enter bootloader mode: reset the firmware with ATZ and send Connect in the startup window.

        Nothing is written here, so any failure once the device may have accepted Connect
        sends it back to its firmware before the error is passed on.
        """
        saved_timeout = self.port.timeout
        self.port.timeout = 0.005
        try:
            self._enter_bootloader(resets)
            self.port.timeout = saved_timeout
            # Connect was sent repeatedly, so let the remaining acknowledgements arrive and drop them.
            self._sleep(0.15)
            try:
                self.request(CMD_SET_COMM_PARAMS, (500).to_bytes(2, "big"))
            except NackError as error:
                if error.code != ERR_UNKNOWN_COMMAND:
                    raise
        except ConnectError:
            raise
        except BaseException:
            self.port.timeout = saved_timeout
            self.reset()
            raise
        finally:
            self.port.timeout = saved_timeout

    def _enter_bootloader(self, resets: int) -> None:
        self._discard_input()
        connected = self._poll_connect(0.3)
        if connected:
            self.log("device was already in bootloader mode")
        attempt = 0
        while not connected and attempt < resets:
            attempt += 1
            self.log(f"resetting device with ATZ (attempt {attempt} of {resets})")
            self._clear_firmware_input()
            self.port.write(b"ATZ\r")
            self._sleep(0.025)
            connected = self._poll_connect(1.0)
        if not connected:
            raise ConnectError("the bootloader did not answer Connect; check the port and that nothing else has it open")

    def read_info(self) -> DeviceInfo:
        raw = self.request(CMD_GET_VERSION, reply_len=2)
        version = (raw[0], raw[1])
        device_id = int.from_bytes(self.request(CMD_GET_DEV_ID, reply_len=2), "big")

        if version >= (2, 10):
            device_name = _text(self.request(CMD_GET_DEVICE_NAME_EX, reply_len=lambda n: n <= 64))
        else:
            device_name = _text(self.request(CMD_GET_DEVICE_NAME, reply_len=32))

        if version >= (3, 8) or (version[0] == 2 and version >= (2, 17)):
            rev = self.request(CMD_GET_ASSEMBLY_REV, reply_len=lambda n: n >= 3)
            revision = "unknown" if rev[:3] == b"\xff\xff\xff" else ".".join(str(b) for b in rev[:3])
        else:
            rev = self.request(CMD_GET_HW_REV, reply_len=2)
            revision = ".".join(str(b) for b in rev)

        serial_number = _text(self.request(CMD_GET_SERIAL, reply_len=lambda n: 1 <= n <= 32))
        firmware_valid = self.firmware_valid()

        min_version = None
        try:
            raw = self.request(CMD_GET_MIN_FW_VER, reply_len=lambda n: n in (0, 4))
            if raw:
                min_version = ".".join(str(b) for b in raw[:3])
        except NackError as error:
            if error.code != ERR_UNKNOWN_COMMAND:
                raise
        return DeviceInfo(version, device_id, device_name, revision, serial_number, firmware_valid, min_version)

    def firmware_valid(self) -> bool:
        return self.request(CMD_GET_FW_STATUS, reply_len=1) != b"\x00"

    def reset(self) -> bool:
        """Leave the bootloader. Returns whether the device acknowledged.

        The device restarts into its firmware if that is valid. Never raises StnError or a
        port error. Reset is sent at most twice. If the first was carried out and only its
        acknowledgement was lost, the second reaches the restarted firmware as stray input,
        which callers clear with a carriage return.
        """
        try:
            self.request(CMD_RESET, timeout=0.5, retries=1, can_resend_last=False)
            return True
        except (StnError, *PORT_ERRORS):
            return False

    # ---- upload

    def upload(self, firmware: FirmwareFile, chunk_size: int = DEFAULT_CHUNK_SIZE, progress=None) -> None:
        index: int | None = 0
        while index is not None:
            image = firmware.images[index]
            try:
                self._upload_image(image, chunk_size, progress)
                index = image.next_index
            except NackError as error:
                if (image.type == IMAGE_VALIDATION and error.code == ERR_VERIFICATION
                        and image.error_index is not None):
                    self.log(f"image {image.index} failed validation, continuing with image {image.error_index}")
                    index = image.error_index
                else:
                    raise

    def _upload_image(self, image: FirmwareImage, chunk_size: int, progress) -> None:
        size = len(image.data)
        reply = self.request(CMD_START_UPLOAD, size.to_bytes(3, "big") + bytes([UPLOAD_MODE_DEFAULT]),
                             timeout=10.0, reply_len=2)
        max_chunk = int.from_bytes(reply, "big")
        chunk = min(chunk_size, max_chunk) // CHUNK_ALIGNMENT * CHUNK_ALIGNMENT
        if chunk == 0:
            raise StnError(f"bootloader accepts chunks of at most {max_chunk} bytes, below the minimum of 16")
        total = (size + chunk - 1) // chunk
        if total > 0x10000:
            raise StnError(f"image {image.index} needs {total} chunks, more than the protocol can number")
        self.log(f"image {image.index} ({IMAGE_TYPE_NAMES[image.type]}): {size} bytes in {total} chunks of {chunk}")

        for number in range(total):
            echo = number.to_bytes(2, "big")
            piece = image.data[number * chunk:(number + 1) * chunk]
            self.request(CMD_SEND_CHUNK, echo + piece, timeout=5.0, reply_len=2,
                         accept=lambda reply, echo=echo: reply == echo)
            self.chunks_acknowledged += 1
            if progress is not None:
                progress(image.index, number + 1, total)


def _text(raw: bytes) -> str:
    return raw.split(b"\x00", 1)[0].decode("ascii", "replace").strip()


# --------------------------------------------------------------------------
# Firmware-mode helpers (AT/ST text commands)

def firmware_command(port, command: str, timeout: float = 3.0) -> str | None:
    """Send one AT/ST command to running firmware. Returns its reply, or None if no prompt came."""
    port.reset_input_buffer()
    port.write(command.encode("ascii") + b"\r")
    buffer = b""
    deadline = _clock() + timeout
    while _clock() < deadline:
        buffer += port.read(256)
        if b">" in buffer:
            text = buffer.decode("latin1").replace(">", "")
            lines = [line.strip() for line in text.replace("\r", "\n").split("\n")]
            return "\n".join(line for line in lines if line and line != command)
    return None


def firmware_identity(port) -> str | None:
    if firmware_command(port, "ATE0", timeout=1.5) is None:
        return None
    return firmware_command(port, "STDIX")


# --------------------------------------------------------------------------
# CLI

RECOVERY_ADVICE = (
    "The update did not finish, so the adapter may have no working firmware. It is designed to wait in "
    "its bootloader in that state: leave it plugged in (or replug it) and run the same update command "
    "again. If that keeps failing, use the vendor's updater on Windows or Android.")


def find_port(requested: str | None) -> str:
    if requested:
        return requested
    candidates = sorted(glob.glob("/dev/cu.usbserial-*"))
    if len(candidates) == 1:
        return candidates[0]
    if not candidates:
        raise StnError("no /dev/cu.usbserial-* device found; plug the adapter in or pass --port")
    raise StnError("several serial devices found, pass --port: " + ", ".join(candidates))


def open_port(path: str, baud: int = FIRMWARE_BAUD):
    import serial  # imported here so the protocol code can be tested without pyserial

    try:
        return serial.Serial(path, baud, timeout=0.02, write_timeout=5)
    except PORT_ERRORS as error:
        raise StnError(f"cannot open {path}: {error}") from error


@contextlib.contextmanager
def keep_awake():
    """Stop the Mac from idle-sleeping. Closing the lid can still put it to sleep."""
    helper = None
    if sys.platform == "darwin":
        with contextlib.suppress(OSError):
            helper = subprocess.Popen(["caffeinate", "-i", "-w", str(os.getpid())])
    try:
        yield
    finally:
        if helper is not None:
            helper.terminate()
            helper.wait()


def describe_firmware(firmware: FirmwareFile, size: int) -> str:
    lines = [f"File size:    {size} bytes",
             "Device IDs:   " + ", ".join(f"0x{i:04X}" for i in firmware.device_ids),
             f"Images:       {len(firmware.images)}"]
    for image in firmware.images:
        nxt = "end" if image.next_index is None else f"image {image.next_index}"
        lines.append(f"  image {image.index}: {IMAGE_TYPE_NAMES[image.type]}, {len(image.data)} bytes "
                     f"at offset {image.offset}, then {nxt}")
    return "\n".join(lines)


def describe_device(info: DeviceInfo) -> str:
    return "\n".join([
        f"Device name:  {info.device_name}",
        f"Device ID:    0x{info.device_id:04X}",
        f"Revision:     {info.revision}",
        f"Serial #:     {info.serial_number}",
        f"Bootloader:   {info.bootloader_version[0]}.{info.bootloader_version[1]}",
        f"Min firmware: {info.min_firmware_version or 'not reported'}",
        f"Firmware:     {'valid' if info.firmware_valid else 'NOT VALID (device stays in bootloader)'}",
    ])


def fit_problem(firmware: FirmwareFile, info: DeviceInfo, force: bool) -> str | None:
    """Why this file must not be flashed to this device, or None if it may be."""
    if not firmware.supports(info.device_id):
        return (f"this file is for device ID(s) {', '.join(f'0x{i:04X}' for i in firmware.device_ids)}, "
                f"the device is 0x{info.device_id:04X}")
    if info.bootloader_version[0] not in SUPPORTED_BOOTLOADER_MAJORS and not force:
        return (f"bootloader {info.bootloader_version[0]}.{info.bootloader_version[1]} is untested "
                "with this tool (pass --force to try anyway)")
    return None


def load_firmware(path: str) -> tuple[FirmwareFile, int]:
    try:
        with open(path, "rb") as handle:
            blob = handle.read()
    except OSError as error:
        raise StnError(f"cannot read {path}: {error}") from error
    return parse_firmware(blob), len(blob)


def leave_bootloader(bootloader: Bootloader) -> None:
    """Reset the device out of its bootloader, and warn if it does not seem to have left."""
    if bootloader.reset():
        return
    # No acknowledgement. Either the reset never happened, or it did and the reply was lost.
    # In the second case the firmware is running: clear its input line and see if it answers.
    try:
        _sleep(0.5)
        bootloader.port.write(b"\r")
        _sleep(0.2)
        if firmware_identity(bootloader.port) is not None:
            return
    except PORT_ERRORS:
        pass
    print("warning: the adapter did not acknowledge the reset and may still be in its bootloader; "
          "replug it to start its firmware", file=sys.stderr)


def failed_upload_advice(bootloader: Bootloader) -> str:
    """What to tell the user after an upload failed.

    The adapter is restarted only when no chunk was accepted and the bootloader still reports
    valid firmware, which means the old firmware is untouched. Once any chunk has been
    accepted the adapter is left in its bootloader for the update to be run again.
    """
    if bootloader.chunks_acknowledged:
        return RECOVERY_ADVICE
    try:
        if not bootloader.firmware_valid():
            return RECOVERY_ADVICE
        leave_bootloader(bootloader)
    except (StnError, KeyboardInterrupt, *PORT_ERRORS):
        return RECOVERY_ADVICE
    return ("Nothing was written: the bootloader reports that the existing firmware is still valid, "
            "so the adapter was restarted. Run `info` to confirm the version it is running.")


def _close(port) -> None:
    with contextlib.suppress(*PORT_ERRORS):
        port.close()


def cmd_inspect(args) -> int:
    firmware, size = load_firmware(args.file)
    print(describe_firmware(firmware, size))
    return 0


def cmd_info(args) -> int:
    port = open_port(find_port(args.port), args.baud)
    try:
        identity = firmware_identity(port)
        print("Firmware reports:")
        print(identity if identity else "  (no answer; the device may already be in bootloader mode)")
        bootloader = Bootloader(port, _logger(args.verbose))
        bootloader.connect()
        try:
            print("\nBootloader reports:")
            print(describe_device(bootloader.read_info()))
        finally:
            leave_bootloader(bootloader)
    finally:
        _close(port)
    return 0


def cmd_update(args) -> int:
    firmware, size = load_firmware(args.file)
    print(describe_firmware(firmware, size))
    port = open_port(find_port(args.port), args.baud)
    try:
        identity = firmware_identity(port)
        if identity:
            print("\nCurrent firmware reports:\n" + identity)
        bootloader = Bootloader(port, _logger(args.verbose))
        bootloader.connect()

        # Nothing has been written yet, so any failure here puts the device back into its firmware.
        try:
            info = bootloader.read_info()
            print("\nBootloader reports:\n" + describe_device(info))
            problem = fit_problem(firmware, info, args.force)
        except BaseException:
            leave_bootloader(bootloader)
            raise
        if problem:
            leave_bootloader(bootloader)
            raise StnError("nothing written: " + problem)
        if not args.execute:
            leave_bootloader(bootloader)
            print("\nDry run: the file fits this device. Nothing was written. Add --execute to flash.")
            return 0

        print("\nFlashing. Do not unplug the adapter.")
        started = _clock()
        try:
            with keep_awake():
                bootloader.upload(firmware, args.chunk_size, _progress_printer())
                print()
                valid = bootloader.firmware_valid()
        except KeyboardInterrupt as error:
            print()
            raise StnError("interrupted.\n" + failed_upload_advice(bootloader)) from error
        except (StnError, *PORT_ERRORS) as error:
            print()
            raise StnError(f"{error}\n{failed_upload_advice(bootloader)}") from error
        if not valid:
            raise StnError("the upload finished but the bootloader says the firmware is not valid.\n" + RECOVERY_ADVICE)
        print(f"Bootloader confirms the firmware is valid ({_clock() - started:.1f} s).")

        # The firmware is written and verified. Trouble from here on is reported, not treated as failure.
        identity = None
        try:
            leave_bootloader(bootloader)
            _sleep(1.5)
            identity = firmware_identity(port)
        except PORT_ERRORS as error:
            print(f"warning: lost the serial port after the update ({error})")
        print("\nNew firmware reports:\n" + (identity or "  (no answer; replug the adapter and run `info`)"))
    finally:
        _close(port)
    return 0


def _logger(verbose: bool):
    return (lambda message: print(f"  [{message}]", file=sys.stderr)) if verbose else (lambda message: None)


def _progress_printer():
    def show(image: int, done: int, total: int) -> None:
        width = 30
        filled = width * done // total
        print(f"\r  image {image} [{'#' * filled}{'.' * (width - filled)}] {done}/{total} chunks",
              end="", flush=True)
    return show


def _chunk_size(text: str) -> int:
    value = int(text)
    if value <= 0 or value % CHUNK_ALIGNMENT:
        raise argparse.ArgumentTypeError("must be a positive multiple of 16")
    return value


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Firmware updater for OBDLink / STN devices.")
    parser.add_argument("-v", "--verbose", action="store_true", help="log protocol steps to stderr")
    sub = parser.add_subparsers(dest="command", required=True)

    inspect = sub.add_parser("inspect", help="show what a firmware file contains")
    inspect.add_argument("file")
    inspect.set_defaults(func=cmd_inspect)

    def add_port_options(command) -> None:
        command.add_argument("--port", help="serial device (default: the only /dev/cu.usbserial-*)")
        command.add_argument("--baud", type=int, default=FIRMWARE_BAUD,
                             help=f"baud rate the firmware is set to (default {FIRMWARE_BAUD})")

    info = sub.add_parser("info", help="read device details (restarts the adapter, writes nothing)")
    add_port_options(info)
    info.set_defaults(func=cmd_info)

    update = sub.add_parser("update", help="flash a firmware file (dry run unless --execute)")
    update.add_argument("file")
    add_port_options(update)
    update.add_argument("--execute", action="store_true", help="actually write the firmware")
    update.add_argument("--force", action="store_true", help="allow an untested bootloader major version")
    update.add_argument("--chunk-size", type=_chunk_size, default=DEFAULT_CHUNK_SIZE,
                        help=f"bytes per chunk, a multiple of 16 (default {DEFAULT_CHUNK_SIZE})")
    update.set_defaults(func=cmd_update)

    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except StnError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    except PORT_ERRORS as error:
        print(f"error: serial port failure: {error}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        print("\ninterrupted", file=sys.stderr)
        return 130


if __name__ == "__main__":
    sys.exit(main())
