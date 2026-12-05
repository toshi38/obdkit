#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.10"
# dependencies = ["pyserial>=3.5"]
# ///
"""Firmware updater for OBDLink / STN devices over a serial port.

Speaks the STN bootloader protocol (see docs/firmware-update.md).

    stnflash.py inspect FILE.bin            parse a firmware file, no device needed
    stnflash.py info [--port DEV]           read device details, in firmware and in bootloader
    stnflash.py update FILE.bin [--port DEV] [--sha256 HEX] [--execute]

`update` is a dry run unless --execute is given: it enters the bootloader,
checks that the file fits the device, then resets the device without writing.

`info` and `update` talk only to a port with the adapter's USB ID, and reset what is on it
only after its firmware has named an STN chip. --recover (with --port) is for an adapter
that waits in its bootloader after an interrupted update and cannot answer that question.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import os
import re
import shlex
import signal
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
MAX_CHUNKS = 0x10000
DEFAULT_CHUNK_SIZE = 1024
FIRMWARE_BAUD = 115200
ADAPTER_USB_ID = (0x0403, 0x6015)
IDENTITY_QUERY = "STDIX"
FALLBACK_IDENTITY_QUERY = "STI"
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
    declares_lengths: bool
    """Whether the file has image descriptors. Without them the image is the rest of the file."""
    trailing_bytes: int
    """Bytes after the last image. They belong to no image and are never uploaded."""

    def supports(self, device_id: int) -> bool:
        return device_id in self.device_ids


def parse_firmware(blob: bytes) -> FirmwareFile:
    """Parse a firmware file and refuse one that cannot be complete.

    The format has no checksum, and a file without image descriptors has no length either.
    What can be checked: the header, and that every image lies inside the file and is a
    whole number of 16 byte blocks (the unit the bootloader takes chunks in).
    """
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
    declares_lengths = bool(descriptors)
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
            raise FirmwareFileError(f"image {index} lies outside the file body: the file is truncated or damaged")
        if size % CHUNK_ALIGNMENT:
            raise FirmwareFileError(f"image {index} is {size} bytes, not a multiple of {CHUNK_ALIGNMENT}: "
                                    "the file is truncated or damaged")
        images.append(FirmwareImage(
            index=index, type=kind, offset=offset, data=blob[offset:offset + size],
            next_index=link(index, "next", nxt),
            error_index=link(index, "error", err) if kind == IMAGE_VALIDATION else None))

    _reject_cycles(images)
    trailing = len(blob) - max(image.offset + len(image.data) for image in images)
    return FirmwareFile(device_ids=device_ids, images=tuple(images), declares_lengths=declares_lengths,
                        trailing_bytes=trailing)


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
        # True from just before the first SendChunk is written: from then on the device may hold
        # part of a new image, whatever was or was not acknowledged.
        self.chunk_sent = False
        # True once the last chunk of the last image is acknowledged.
        self.upload_complete = False
        # True from the first Connect sent until the device is known to be out of its bootloader.
        self.maybe_in_bootloader = False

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
                self.maybe_in_bootloader = True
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

        With `resets=0` no ATZ is sent: only a device that is already waiting in its
        bootloader is found. Nothing is written here, so any failure once the device may have
        accepted Connect sends it back to its firmware before the error is passed on.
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
            self.maybe_in_bootloader = False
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
        except (StnError, *PORT_ERRORS):
            return False
        self.maybe_in_bootloader = False
        return True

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
        if total > MAX_CHUNKS:
            raise StnError(f"image {image.index} needs {total} chunks, more than the protocol can number")
        self.log(f"image {image.index} ({IMAGE_TYPE_NAMES[image.type]}): {size} bytes in {total} chunks of {chunk}")

        for number in range(total):
            echo = number.to_bytes(2, "big")
            piece = image.data[number * chunk:(number + 1) * chunk]
            self.chunk_sent = True
            self.request(CMD_SEND_CHUNK, echo + piece, timeout=5.0, reply_len=2,
                         accept=lambda reply, echo=echo: reply == echo)
            self.chunks_acknowledged += 1
            if number == total - 1 and image.next_index is None:
                self.upload_complete = True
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


def is_stn_identity(reply: str) -> bool:
    """Whether a reply to an identity query names an STN chip, such as STN2232."""
    return re.search(r"\bSTN\d{4}\b", reply) is not None


def firmware_identity(port) -> str | None:
    """Ask running firmware what it is. Returns its reply, or None if no prompt came.

    These are the first bytes the tool sends to a port. The queries only print: they change
    no setting, and they do not start with AT, so a modem does not act on them. The first
    query is sent a second time when nothing answers, because an adapter that is still
    starting does not hear it, or when the reply does not name an STN chip, because input
    left on the adapter's line makes the first query unreadable. Firmware that answers but
    does not know that query is asked once with the shorter one.
    """
    reply = None
    for _ in range(2):
        reply = firmware_command(port, IDENTITY_QUERY, timeout=1.5)
        if reply is not None and is_stn_identity(reply):
            return reply
    if reply is None:
        return None
    return firmware_command(port, FALLBACK_IDENTITY_QUERY, timeout=1.5)


# --------------------------------------------------------------------------
# Serial ports

@dataclass(frozen=True)
class SerialPortInfo:
    device: str
    vid: int | None
    pid: int | None
    product: str

    def is_adapter(self) -> bool:
        return (self.vid, self.pid) == ADAPTER_USB_ID

    def describe(self) -> str:
        usb = "not USB" if self.vid is None or self.pid is None else f"{self.vid:04x}:{self.pid:04x}"
        return f"{self.device}  {usb}  {self.product}".rstrip()


def list_serial_ports() -> list[SerialPortInfo]:
    """The serial ports of this system with their USB IDs. Opens no port and sends nothing."""
    from serial.tools import list_ports  # imported here so the protocol code can be tested without pyserial

    return [SerialPortInfo(port.device, port.vid, port.pid, port.product or "")
            for port in sorted(list_ports.comports(), key=lambda port: port.device)]


def find_port(requested: str | None) -> str:
    """The port to talk to. It must have the adapter's USB ID, and be the only one that has
    unless it is named with --port. Sends nothing."""
    ports = list_serial_ports()
    wanted = f"{ADAPTER_USB_ID[0]:04x}:{ADAPTER_USB_ID[1]:04x}"
    listing = "Serial ports found:\n" + ("\n".join("  " + port.describe() for port in ports) or "  (none)")
    if requested:
        real = os.path.realpath(requested)
        match = next((port for port in ports
                      if port.device == requested or os.path.realpath(port.device) == real), None)
        if match is None:
            raise StnError(f"{requested} is not a serial port this system lists, so nothing was sent to it. {listing}")
        if not match.is_adapter():
            raise StnError(f"{requested} does not have the adapter's USB ID {wanted}, so nothing was sent to it. "
                           f"{listing}")
        return requested
    candidates = [port for port in ports if port.is_adapter()]
    if len(candidates) == 1:
        return candidates[0].device
    if not ports:
        raise StnError("no serial port found; plug the adapter in")
    if not candidates:
        raise StnError(f"no serial port with the adapter's USB ID {wanted} found, so nothing was sent. "
                       f"Plug the adapter in. {listing}")
    raise StnError(f"several serial ports have the adapter's USB ID {wanted}; name the adapter's with --port. "
                   f"{listing}")


def select_port(args) -> str:
    if args.recover and not args.port:
        raise StnError("--recover needs --port: name the port of the adapter that is waiting in its bootloader")
    return find_port(args.port)


def open_port(path: str, baud: int = FIRMWARE_BAUD):
    import serial  # imported here so the protocol code can be tested without pyserial

    try:
        return serial.Serial(path, baud, timeout=0.02, write_timeout=5)
    except PORT_ERRORS as error:
        raise StnError(f"cannot open {path}: {error}") from error


# --------------------------------------------------------------------------
# Being stopped

class Interrupted(KeyboardInterrupt):
    """A signal asked the tool to stop. It takes the same path as Ctrl-C."""

    def __init__(self, signum: int):
        super().__init__()
        self.signum = signum


class StopSignals:
    """Turns SIGINT, SIGHUP, SIGTERM and SIGQUIT into one interrupt per run.

    Only the first signal raises. Later ones are ignored, so that what follows a stop
    (bringing the adapter to rest, the advice, closing the port) cannot be cut short by a
    second signal. While an upload is being finished, SIGHUP does not stop the tool at all.
    A signal that was being ignored when the tool started stays ignored.
    """

    NAMES = ("SIGINT", "SIGHUP", "SIGTERM", "SIGQUIT")

    def __init__(self) -> None:
        self.stopped = False
        self.hangup_seen = False
        self._finishing = False
        self._saved: dict = {}

    def _handle(self, signum, frame) -> None:
        hangup = signum == getattr(signal, "SIGHUP", None)
        if hangup:
            self.hangup_seen = True
        if self.stopped or (self._finishing and hangup):
            return
        self.stopped = True
        raise Interrupted(signum)

    def done(self) -> None:
        """From here on no signal stops the tool: it is already on its way out."""
        self.stopped = True

    @contextlib.contextmanager
    def installed(self):
        for name in self.NAMES:
            signum = getattr(signal, name, None)
            if signum is None or signal.getsignal(signum) is signal.SIG_IGN:
                continue
            with contextlib.suppress(ValueError):  # only the main thread can set handlers
                self._saved[signum] = signal.signal(signum, self._handle)
        try:
            yield self
        finally:
            for signum, previous in self._saved.items():
                # A handler that was not set from Python is reported as None and cannot be put back.
                signal.signal(signum, signal.SIG_DFL if previous is None else previous)
            self._saved.clear()

    @contextlib.contextmanager
    def finishing_upload(self):
        """From StartUpload until the adapter is reset, a terminal that goes away stops nothing.

        Stopping there leaves the adapter without firmware and needing a second full upload.
        Finishing takes seconds and leaves it working.
        """
        self._finishing = True
        try:
            yield
        finally:
            self._finishing = False


def stop_name(stop: KeyboardInterrupt) -> str:
    signum = getattr(stop, "signum", None)
    if signum is None or signum == signal.SIGINT:
        return "interrupted"
    return f"interrupted by {signal.Signals(signum).name}"


def _write(stream, text: str) -> None:
    """Write to a stream without failing when the terminal is gone or a pipe was closed.

    After the first failure the stream's file descriptor is pointed at the null device, so
    that what is left in its buffer, and the interpreter's flush at exit, do not fail.
    """
    try:
        stream.write(text)
        stream.flush()
    except (OSError, ValueError):
        with contextlib.suppress(OSError, ValueError, AttributeError):
            null = os.open(os.devnull, os.O_WRONLY)
            try:
                os.dup2(null, stream.fileno())
            finally:
                os.close(null)


def _tell(message: str = "", file=None) -> None:
    """Print to stderr without failing when the terminal is gone."""
    _write(file or sys.stderr, message + "\n")


def _say(message: str = "") -> None:
    """Print to stdout without failing when the terminal is gone."""
    _tell(message, file=sys.stdout)


def _is_terminal() -> bool:
    try:
        return sys.stdin.isatty() and sys.stdout.isatty()
    except (AttributeError, ValueError):
        return False


# --------------------------------------------------------------------------
# CLI

BEFORE, UPLOAD, VERIFIED = "before", "upload", "verified"

NOTHING_SENT = "Nothing was sent to the adapter."
NOTHING_WRITTEN = "Nothing was written to the adapter."
STILL_IN_BOOTLOADER = (
    "Nothing was written to the adapter, but it may still be in its bootloader: replug it to start its "
    "firmware.")
VERIFIED_NOTE = "The new firmware is written and verified: the bootloader confirmed that it is valid."
VERIFIED_RESTARTED = "The adapter was restarted. Run `info` to see the version it runs."
VERIFIED_REPLUG = (
    "The adapter did not acknowledge the reset and may still be in its bootloader: replug it, then run "
    "`info` to see the version it runs.")


class Run:
    """What this run has done to the adapter, for what to do and to say when it stops."""

    def __init__(self, stops: StopSignals):
        self.stops = stops
        self.bootloader: Bootloader | None = None
        self.stage = BEFORE
        self.recovery = ""
        self.note_path: str | None = None

    def outcome(self, text: str) -> str:
        """Pass on what is said about the outcome of an update.

        When the terminal went away during the run, nobody can read it there, so it is also
        written to a file next to the firmware file.
        """
        if self.stops.hangup_seen and self.note_path:
            with contextlib.suppress(OSError):
                with open(self.note_path, "w", encoding="utf-8") as handle:
                    handle.write(text + "\n")
        return text


def command_line(args, path: str, *, recover: bool) -> str:
    """The command that repeats this run on the same port, for the user to copy."""
    script = os.path.abspath(__file__)
    with contextlib.suppress(ValueError):
        relative = os.path.relpath(script)
        if not relative.startswith(os.pardir):
            script = relative
    words = ["uv", "run", script, args.command]
    update = args.command == "update"
    if update:
        words.append(os.path.abspath(args.file))
    words += ["--port", path]
    if args.baud != FIRMWARE_BAUD:
        words += ["--baud", str(args.baud)]
    if update:
        if args.chunk_size != DEFAULT_CHUNK_SIZE:
            words += ["--chunk-size", str(args.chunk_size)]
        if args.force:
            words.append("--force")
        if args.sha256:
            words += ["--sha256", args.sha256]
    if recover:
        words.append("--recover")
    if update and args.execute:
        words.append("--execute")
    return shlex.join(words)


def recovery_advice(command: str) -> str:
    return (
        "The update did not finish, so the adapter may have no working firmware. By the vendor's design it "
        "waits in its bootloader in that state, where it answers no AT command, and can be flashed again. "
        "Leave it plugged in (or replug it) and run:\n\n"
        f"    {command}\n\n"
        "If that fails in the same way, the file may be damaged: download it again and compare its SHA-256 "
        "with a value you trust before another try. If it keeps failing, use the vendor's updater on Windows "
        "or Android.")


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


def describe_firmware(firmware: FirmwareFile, size: int, digest: str) -> str:
    lines = [f"File size:    {size} bytes",
             f"SHA-256:      {digest}",
             "Device IDs:   " + ", ".join(f"0x{i:04X}" for i in firmware.device_ids),
             f"Images:       {len(firmware.images)}"]
    for image in firmware.images:
        nxt = "end" if image.next_index is None else f"image {image.next_index}"
        lines.append(f"  image {image.index}: {IMAGE_TYPE_NAMES[image.type]}, {len(image.data)} bytes "
                     f"at offset {image.offset}, then {nxt}")
    if firmware.trailing_bytes:
        lines.append(f"warning: the file has {firmware.trailing_bytes} bytes after its last image. "
                     "They belong to no image and are not uploaded.")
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
    """Why this file must not be flashed to this device, or None if it may be.

    `force` allows a bootloader major version the tool has not been used with. It has no
    effect on the device ID check.
    """
    if not firmware.supports(info.device_id):
        return (f"this file is for device ID(s) {', '.join(f'0x{i:04X}' for i in firmware.device_ids)}, "
                f"the device is 0x{info.device_id:04X}")
    if info.bootloader_version[0] not in SUPPORTED_BOOTLOADER_MAJORS and not force:
        return (f"bootloader {info.bootloader_version[0]}.{info.bootloader_version[1]} is untested "
                "with this tool (pass --force to try anyway)")
    return None


def chunking_problem(firmware: FirmwareFile, chunk_size: int) -> str | None:
    """Why this file cannot be sent in chunks of this size, or None if it can."""
    for image in firmware.images:
        total = (len(image.data) + chunk_size - 1) // chunk_size
        if total > MAX_CHUNKS:
            return (f"image {image.index} needs {total} chunks of {chunk_size} bytes, more than the protocol "
                    "can number; pass a larger --chunk-size")
    return None


def load_firmware(path: str) -> tuple[FirmwareFile, int, str]:
    """Read and check a firmware file. Returns it with its size and its SHA-256."""
    try:
        with open(path, "rb") as handle:
            blob = handle.read()
    except OSError as error:
        raise StnError(f"cannot read {path}: {error}") from error
    return parse_firmware(blob), len(blob), hashlib.sha256(blob).hexdigest()


def confirm_unpinned(firmware: FirmwareFile, digest: str) -> None:
    """Say what could not be checked about a file that is not pinned, and ask before flashing it."""
    if firmware.declares_lengths:
        gap = ("This firmware file carries no checksum, so the tool cannot tell a file with damaged bytes "
               "from a good one.")
    else:
        gap = ("This firmware file carries no length and no checksum, so the tool cannot tell a complete "
               "file from one that was cut short on a 16 byte boundary or has damaged bytes.")
    if not _is_terminal():
        raise StnError(
            f"{gap} Flashing a file that is not pinned needs a confirmation, and there is no terminal to "
            "ask on, so nothing was sent to the adapter. Compare the SHA-256 printed above with a value you "
            "trust and pass it with --sha256 to flash unattended.")
    try:
        print(f"\n{gap} The bootloader checks the image and rejects a bad one, but that can be after the "
              "existing firmware is gone, which leaves the adapter waiting in its bootloader until a good "
              "file is flashed.\n"
              f"SHA-256 of this file: {digest}\n"
              "Compare it with a value you trust (docs/firmware-update.md), or pass it with --sha256 to pin "
              "the file, which also skips this question.", flush=True)
        answer = input("Type flash to continue: ")
    except EOFError:
        answer = ""
    except OSError as error:
        raise StnError("the confirmation could not be shown or read, so nothing was sent to the "
                       f"adapter ({error})") from error
    if answer.strip() != "flash":
        raise StnError("not confirmed, so nothing was sent to the adapter")


def leave_bootloader(bootloader: Bootloader) -> bool:
    """Reset the device out of its bootloader. Returns whether it is known to have left.

    Never raises StnError or a port error, and prints nothing.
    """
    if bootloader.reset():
        return True
    # No acknowledgement. Either the reset never happened, or it did and the reply was lost.
    # In the second case the firmware is running: clear its input line and see if it answers.
    try:
        _sleep(0.5)
        bootloader.port.write(b"\r")
        _sleep(0.2)
        if firmware_identity(bootloader.port) is not None:
            bootloader.maybe_in_bootloader = False
            return True
    except PORT_ERRORS:
        pass
    return False


def enter_bootloader(bootloader: Bootloader, path: str, args) -> None:
    """Find out what is on the port, and enter its bootloader only if it is the adapter.

    Running firmware has to name an STN chip before it is reset. When nothing answers, the
    port gets nothing more unless --recover says an adapter is waiting in its bootloader
    there, and then only Connect packets.
    """
    identity = firmware_identity(bootloader.port)
    if identity is None:
        if not args.recover:
            raise StnError(
                f"no answer to the identity query on {path}, so nothing else was sent. Check that nothing "
                "else has the port open, and pass --baud if the adapter's baud rate was changed. An adapter "
                "that is waiting in its bootloader after an interrupted update cannot answer. If that is "
                "what is on this port, run:\n\n"
                f"    {command_line(args, path, recover=True)}\n")
        _say(f"No answer from firmware on {path}. Looking for a waiting bootloader, as --recover asks.")
        try:
            bootloader.connect(resets=0)
        except ConnectError as error:
            raise StnError(f"no bootloader answered on {path}. Replug the adapter and run the command "
                           "again.") from error
    elif not is_stn_identity(identity):
        raise StnError(f"the device on {path} answered the identity queries but is not an STN adapter, so "
                       f"nothing else was sent. It said:\n{identity}")
    else:
        _say("Firmware reports:\n" + identity)
        bootloader.connect()


def failed_upload_advice(bootloader: Bootloader, recovery: str) -> str:
    """What to tell the user after an upload failed.

    Once a SendChunk has been sent the device may hold part of a new image, or all of a
    short one, whether or not the chunk was acknowledged. The adapter is then left in its
    bootloader for the update to be run again, whatever it reports about its firmware. It is
    restarted only when no chunk was sent and the bootloader still reports valid firmware.
    """
    if bootloader.chunk_sent:
        return recovery_advice(recovery)
    try:
        if not bootloader.firmware_valid():
            return recovery_advice(recovery)
        restarted = leave_bootloader(bootloader)
    except (StnError, KeyboardInterrupt, *PORT_ERRORS):
        return recovery_advice(recovery)
    known = "No chunk was sent, and the bootloader reports that the existing firmware is still valid"
    if not restarted:
        return (f"{known}. The adapter did not acknowledge the reset and may still be in its bootloader: "
                "replug it to start its firmware, then run `info` to confirm the version it is running.")
    return f"{known}, so the adapter was restarted. Run `info` to confirm the version it is running."


def leave_untouched(bootloader: Bootloader) -> str:
    """Leave the bootloader after a run that wrote nothing, and say where the adapter is."""
    try:
        if bootloader.maybe_in_bootloader:
            leave_bootloader(bootloader)
    except KeyboardInterrupt:
        pass
    return STILL_IN_BOOTLOADER if bootloader.maybe_in_bootloader else NOTHING_WRITTEN


def state_after_stop(run: Run) -> str:
    """Bring the adapter to rest after the tool was told to stop, and say where it is.

    Runs after the first stop signal, when no further signal raises. An upload whose every
    chunk was acknowledged is not a failed upload: the bootloader is asked whether the
    firmware is valid, and if it is, the adapter is reset like after any finished update.
    """
    bootloader = run.bootloader
    if run.stage == BEFORE:
        return leave_untouched(bootloader)
    if run.stage == UPLOAD and bootloader.upload_complete:
        try:
            if bootloader.firmware_valid():
                run.stage = VERIFIED
        except (StnError, KeyboardInterrupt, *PORT_ERRORS):
            pass
    if run.stage == UPLOAD:
        return run.outcome(failed_upload_advice(bootloader, run.recovery))
    try:
        if bootloader.maybe_in_bootloader:
            leave_bootloader(bootloader)
    except KeyboardInterrupt:
        pass
    return run.outcome(
        VERIFIED_NOTE + " " + (VERIFIED_REPLUG if bootloader.maybe_in_bootloader else VERIFIED_RESTARTED))


def run_on_port(args, path: str, body) -> int:
    """Open the port, run `body`, and whatever ends it, leave the adapter in a known state and say which.

    This is the only place where a port error is expected, so it is the only place where an
    OSError is reported as a failure of the serial port.
    """
    run = args.run
    port = open_port(path, args.baud)
    run.bootloader = Bootloader(port, _logger(args.verbose))
    try:
        return body(run)
    except KeyboardInterrupt as stop:
        run.stops.done()
        note = state_after_stop(run)
        if run.stage == UPLOAD:
            raise StnError(f"{stop_name(stop)}.\n{note}") from stop
        _tell(note)
        raise
    except (StnError, *PORT_ERRORS) as error:
        run.stops.done()
        if run.stage == BEFORE:
            state = leave_untouched(run.bootloader)
            # The tool's own refusals say what was sent. Other failures do not.
            if state is STILL_IN_BOOTLOADER or type(error) is not StnError:
                _tell(state)
        if isinstance(error, StnError):
            raise
        raise StnError(f"serial port failure: {error}") from error
    finally:
        run.stops.done()
        _close(port)


def _close(port) -> None:
    with contextlib.suppress(*PORT_ERRORS):
        port.close()


def cmd_inspect(args) -> int:
    firmware, size, digest = load_firmware(args.file)
    print(describe_firmware(firmware, size, digest), flush=True)
    return 0


def cmd_info(args) -> int:
    path = select_port(args)

    def info(run: Run) -> int:
        bootloader = run.bootloader
        enter_bootloader(bootloader, path, args)
        _say("\nBootloader reports:\n" + describe_device(bootloader.read_info()))
        if not leave_bootloader(bootloader):
            _tell(STILL_IN_BOOTLOADER)
        return 0

    return run_on_port(args, path, info)


def cmd_update(args) -> int:
    firmware, size, digest = load_firmware(args.file)
    _say(describe_firmware(firmware, size, digest))
    if args.sha256 and digest != args.sha256:
        raise StnError(f"the SHA-256 of {args.file} is not the one given with --sha256, so nothing was sent "
                       "to the adapter. The file is damaged or is not the file that was pinned.")
    problem = chunking_problem(firmware, args.chunk_size)
    if problem:
        raise StnError("nothing sent: " + problem)
    path = select_port(args)
    if args.execute and not args.sha256:
        confirm_unpinned(firmware, digest)

    def update(run: Run) -> int:
        bootloader = run.bootloader
        run.recovery = command_line(args, path, recover=True)
        run.note_path = os.path.abspath(args.file) + ".stnflash.txt"

        # Nothing is written up to the upload, so any failure puts the device back into its firmware.
        enter_bootloader(bootloader, path, args)
        info = bootloader.read_info()
        _say("\nBootloader reports:\n" + describe_device(info))
        problem = fit_problem(firmware, info, args.force)
        if problem:
            raise StnError("nothing written: " + problem)
        if not args.execute:
            if not leave_bootloader(bootloader):
                _tell(STILL_IN_BOOTLOADER)
            _say("\nDry run: the file fits this device. Nothing was written. Add --execute to flash.")
            return 0

        _say("\nFlashing. Do not unplug the adapter.")
        started = _clock()
        with keep_awake(), run.stops.finishing_upload():
            run.stage = UPLOAD
            try:
                bootloader.upload(firmware, args.chunk_size, _progress_printer())
                _say()
                if not bootloader.firmware_valid():
                    raise StnError("the upload finished but the bootloader says the firmware is not valid.")
            except (StnError, *PORT_ERRORS) as error:
                run.stops.done()
                advice = run.outcome(failed_upload_advice(bootloader, run.recovery))
                raise StnError(f"{error}\n{advice}") from error
            run.stage = VERIFIED
            elapsed = _clock() - started
            restarted = leave_bootloader(bootloader)

        # The firmware is written and verified. Trouble from here on is reported, not treated as failure.
        _say(run.outcome(f"Bootloader confirms the firmware is valid ({elapsed:.1f} s). "
                         + (VERIFIED_RESTARTED if restarted else VERIFIED_REPLUG)))
        _say(f"SHA-256 of the file that was flashed: {digest}")
        identity = None
        try:
            _sleep(1.5)
            identity = firmware_identity(bootloader.port)
        except PORT_ERRORS as error:
            _tell(f"warning: lost the serial port after the update ({error})")
        _say("\nNew firmware reports:\n" + (identity or "  (no answer; replug the adapter and run `info`)"))
        return 0

    return run_on_port(args, path, update)


def _logger(verbose: bool):
    return (lambda message: _tell(f"  [{message}]")) if verbose else (lambda message: None)


def _progress_printer():
    def show(image: int, done: int, total: int) -> None:
        width = 30
        filled = width * done // total
        # A terminal that has gone away must not stop an upload.
        _write(sys.stdout, f"\r  image {image} [{'#' * filled}{'.' * (width - filled)}] {done}/{total} chunks")
    return show


def _chunk_size(text: str) -> int:
    value = int(text)
    if value <= 0 or value % CHUNK_ALIGNMENT:
        raise argparse.ArgumentTypeError("must be a positive multiple of 16")
    return value


def _sha256(text: str) -> str:
    value = text.strip().lower()
    if not re.fullmatch(r"[0-9a-f]{64}", value):
        raise argparse.ArgumentTypeError("must be 64 hexadecimal digits")
    return value


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Firmware updater for OBDLink / STN devices.")
    parser.add_argument("-v", "--verbose", action="store_true", help="log protocol steps to stderr")
    sub = parser.add_subparsers(dest="command", required=True)

    inspect = sub.add_parser("inspect", help="show what a firmware file contains")
    inspect.add_argument("file")
    inspect.set_defaults(func=cmd_inspect)

    def add_port_options(command) -> None:
        command.add_argument("--port", help="serial device of the adapter (default: the only one with "
                                            "the adapter's USB ID)")
        command.add_argument("--baud", type=int, default=FIRMWARE_BAUD,
                             help=f"baud rate the firmware is set to (default {FIRMWARE_BAUD})")
        command.add_argument("--recover", action="store_true",
                             help="the adapter on --port is waiting in its bootloader and cannot say what "
                                  "it is: look for the bootloader there without an answer from firmware")

    info = sub.add_parser("info", help="read device details (restarts the adapter, writes nothing)")
    add_port_options(info)
    info.set_defaults(func=cmd_info)

    update = sub.add_parser("update", help="flash a firmware file (dry run unless --execute)")
    update.add_argument("file")
    add_port_options(update)
    update.add_argument("--execute", action="store_true", help="actually write the firmware")
    update.add_argument("--sha256", type=_sha256, metavar="HEX",
                        help="refuse the file unless this is its SHA-256")
    update.add_argument("--force", action="store_true",
                        help="allow an untested bootloader major version (skips no other check)")
    update.add_argument("--chunk-size", type=_chunk_size, default=DEFAULT_CHUNK_SIZE,
                        help=f"bytes per chunk, a multiple of 16 (default {DEFAULT_CHUNK_SIZE})")
    update.set_defaults(func=cmd_update)

    args = parser.parse_args(argv)
    stops = StopSignals()
    args.run = Run(stops)
    try:
        with stops.installed():
            try:
                return args.func(args)
            except StnError as error:
                stops.done()
                _tell(f"error: {error}")
                return 1
            except OSError as error:
                stops.done()
                _tell(f"error: {error}")
                return 1
            except KeyboardInterrupt as stop:
                stops.done()
                if args.run.bootloader is None:
                    _tell(NOTHING_SENT)
                _tell(f"\n{stop_name(stop)}")
                return 128 + getattr(stop, "signum", signal.SIGINT)
    except KeyboardInterrupt:
        # A signal that arrived while the tool was already returning.
        return 128 + signal.SIGINT


if __name__ == "__main__":
    sys.exit(main())
