import contextlib
import pathlib
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "tools"))

import stnflash as s  # noqa: E402


# --------------------------------------------------------------------------
# Simulated device. It is written from the bootloader specification and shares no code or
# constants with stnflash, so a mistake in stnflash cannot be mirrored here by construction.

def spec_crc(data):
    crc = 0
    for byte in data:
        crc ^= byte << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) & 0xFFFF if crc & 0x8000 else (crc << 1) & 0xFFFF
    return crc


def spec_frame(body):
    body = bytes(body) + spec_crc(body).to_bytes(2, "big")
    out = bytearray(b"\x55\x55")
    for byte in body:
        if byte in (0x55, 0x04, 0x05):
            out.append(0x05)
        out.append(byte)
    out.append(0x04)
    return bytes(out)


class FakeDevice:
    """A pyserial-like port backed by a simulated OBDLink EX."""

    STARTUP_WINDOW = 0.2
    REBOOT_TIME = 0.04

    def __init__(self, device_id=0x2232, bootloader=(4, 4), max_chunk=2048, firmware_version="5.10.3"):
        self.now = 0.0
        self.timeout = 0.02
        self.mode = "firmware"
        self.startup_expires = None
        self.device_id = device_id
        self.bootloader = bootloader
        self.max_chunk = max_chunk
        self.firmware_version = firmware_version
        self.firmware_valid = True
        self.echo = True
        self.knows_stdix = True
        self.rx = bytearray()
        self.line = bytearray()
        self.lines = []
        self.frame = None
        self.stx_run = 0
        self.escaped = False
        self.last_reply = b""
        self.images = []
        self.expected_size = None
        self.next_chunk = 0
        self.chunk_writes = 0
        self.commands = []
        self.closed = False
        # fault injection, keyed by command code
        self.lose_request = {}
        self.lose_reply = {}
        self.crc_nack = {}
        self.garble_reply = {}
        self.duplicate_reply = {}
        self.nack = {}
        self.empty_status = False
        self.unplug_at_chunk = None
        self.unplug_raises = False
        self.interrupt_at_chunk = None
        self.lose_chunk_requests = set()
        self.ignore_atz = 0
        self.old_command_set = False
        self.refuse_start_upload = None
        self.replay_crc_nack = False
        self.lose_crc_nack = 0
        self.boots_at = 0.0

    # ---- clock handed to stnflash
    def clock(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    # ---- port interface
    def close(self):
        self.closed = True

    def reset_input_buffer(self):
        self._check_plugged()
        self.rx.clear()

    def read(self, size):
        self._check_plugged()
        if not self.rx:
            self.now += self.timeout
            return b""
        out = bytes(self.rx[:size])
        del self.rx[:size]
        return out

    def write(self, data):
        self._check_plugged()
        for byte in data:
            self._tick()
            if self.mode == "dead":
                return
            if self.now < self.boots_at:
                continue  # still rebooting: bytes sent now are never seen
            if self.mode == "firmware":
                self._firmware_byte(byte)
            else:
                self._bootloader_byte(byte)

    def _check_plugged(self):
        if self.mode == "dead" and self.unplug_raises:
            raise OSError(6, "Device not configured")

    def _tick(self):
        if self.mode == "startup" and self.startup_expires is not None and self.now > self.startup_expires:
            self.mode = "firmware"
            self.line.clear()

    def _restart(self):
        self.mode = "startup"
        self.echo = True  # a reset puts every setting back to its default, and echo is on by default
        self.boots_at = self.now + self.REBOOT_TIME
        self.startup_expires = self.boots_at + self.STARTUP_WINDOW if self.firmware_valid else None
        self.frame = None
        self.stx_run = 0

    # ---- firmware mode
    def _firmware_byte(self, byte):
        if self.echo:
            self.rx.append(byte)  # every character is sent back as it arrives
        if byte != 0x0D:
            self.line.append(byte)
            return
        line = bytes(self.line)
        self.line.clear()
        self.lines.append(line)
        if line == b"ATZ" and self.ignore_atz:
            self.ignore_atz -= 1
            self.rx += b"?\r\r>"
        elif line == b"ATZ":
            self._restart()
        elif line == b"ATE0":
            self.echo = False
            self.rx += b"OK\r\r>"
        elif line == b"STDIX" and self.knows_stdix:
            self.rx += (b"Device:       OBDLink EX r2.7.1\rFirmware:     STN2232 v"
                        + self.firmware_version.encode() + b"\r\r>")
        elif line == b"STI":
            self.rx += b"STN2232 v" + self.firmware_version.encode() + b"\r\r>"
        else:
            self.rx += b"?\r\r>"

    # ---- bootloader mode
    def _bootloader_byte(self, byte):
        if self.frame is None:
            if byte == 0x55:
                self.stx_run += 1
            elif self.stx_run >= 2:
                self.frame = bytearray()
                self.escaped = False
                self._frame_byte(byte)
            else:
                self.stx_run = 0
        else:
            self._frame_byte(byte)

    def _frame_byte(self, byte):
        if self.escaped:
            self.frame.append(byte)
            self.escaped = False
        elif byte == 0x05:
            self.escaped = True
        elif byte == 0x04:
            body, self.frame, self.stx_run = bytes(self.frame), None, 0
            self._packet(body)
        else:
            self.frame.append(byte)

    def _take(self, table, command):
        if table.get(command, 0) > 0:
            table[command] -= 1
            return True
        return False

    def _send(self, command, reply):
        self.last_reply = reply
        if self._take(self.lose_reply, command):
            return
        if self._take(self.garble_reply, command):
            self.rx += reply[:-2] + bytes([reply[-2] ^ 0x40]) + reply[-1:]
            return
        self.rx += reply
        if self._take(self.duplicate_reply, command):
            self.rx += reply

    def _ack(self, command, data=b""):
        self._send(command, spec_frame(bytes([0x40 | command, len(data)]) + data))

    def _nack(self, command, code, reported_command=None):
        shown = command if reported_command is None else reported_command
        self._send(command, spec_frame(bytes([0x80 | shown, 1, code])))

    def _packet(self, body):
        if len(body) < 5 or spec_crc(body) != 0:
            self.rx += spec_frame(bytes([0x80, 1, 0x01]))
            return
        command = body[0]
        data = body[3:-2]
        if int.from_bytes(body[1:3], "big") != len(data):
            self._nack(command, 0x11)
            return
        if self._take(self.lose_request, command):
            return
        if command == 0x31 and len(data) >= 2 and int.from_bytes(data[:2], "big") in self.lose_chunk_requests:
            self.lose_chunk_requests.discard(int.from_bytes(data[:2], "big"))
            return
        if self._take(self.crc_nack, command):
            reply = spec_frame(bytes([0x80, 1, 0x01]))
            if self.replay_crc_nack:
                self.last_reply = reply
            if self.lose_crc_nack:
                self.lose_crc_nack -= 1
            else:
                self.rx += reply
            return
        if self.mode == "startup":
            if command != 0x03:
                return
            self.mode = "bootloader"
        self.commands.append(command)

        if self.old_command_set and command in (0x05, 0x2E):
            self._nack(command, 0x10)
        elif command == 0x30 and self.refuse_start_upload is not None:
            self._nack(command, self.refuse_start_upload)
        elif command == 0x03:
            self._ack(command)
        elif command == 0x01:
            self.rx += self.last_reply
        elif command == 0x02:
            self._ack(command)
            self._restart()
        elif command == 0x05 and len(data) == 2:
            self._ack(command)
        elif command == 0x06:
            self._ack(command, bytes(self.bootloader))
        elif command == 0x07:
            self._ack(command, self.device_id.to_bytes(2, "big"))
        elif command == 0x0A:
            self._ack(command, b"12345678")
        elif command == 0x0D:
            self._ack(command, b"OBDLink EX")
        elif command == 0x0F:
            self._ack(command, b"" if self.empty_status else bytes([1 if self.firmware_valid else 0]))
        elif command == 0x22:
            self._ack(command, bytes([2, 7, 1]))
        elif command == 0x2E:
            self._ack(command, bytes([5, 6, 0, 0]))
        elif command == 0x30 and len(data) == 4 and data[3] == 0x01:
            self.expected_size = int.from_bytes(data[:3], "big")
            self.images.append(bytearray())
            self.next_chunk = 0
            self.firmware_valid = False
            self._ack(command, self.max_chunk.to_bytes(2, "big"))
        elif command == 0x31:
            self._chunk(data)
        else:
            self._nack(command, 0x10)

    def _chunk(self, data):
        command = 0x31
        if self.expected_size is None or len(data) < 3:
            self._nack(command, 0x30)
            return
        number = int.from_bytes(data[:2], "big")
        chunk = data[2:]
        image = self.images[-1]
        if self.interrupt_at_chunk == number:
            raise KeyboardInterrupt
        if len(chunk) > self.max_chunk:
            self._nack(command, 0x02, reported_command=0)
            return
        remaining = self.expected_size - len(image)
        if number != self.next_chunk or len(chunk) > remaining:
            self._nack(command, 0x30)
            return
        if len(chunk) % 16:
            self._nack(command, 0x11)
            return
        if command in self.nack and self.nack[command][0] == number:
            self._nack(command, self.nack[command][1])
            return
        image += chunk
        self.chunk_writes += 1
        self.next_chunk += 1
        if len(image) == self.expected_size:
            self.firmware_valid = True
            self.expected_size = None
        self._ack(command, data[:2])
        if self.unplug_at_chunk == number:
            self.mode = "dead"
            self.rx.clear()


def session(device):
    return s.Bootloader(device, clock=device.clock, sleep=device.sleep)


def connected(device):
    boot = session(device)
    boot.connect()
    return boot


def make_file(device_ids=(0x2232,), body=bytes(range(256)) * 10, descriptors=None):
    blob = b"STNFWv05" + bytes([len(device_ids)]) + b"".join(i.to_bytes(2, "big") for i in device_ids)
    if descriptors is None:
        return blob + b"\x00" + body
    offset = len(blob) + 1 + 12 * len(descriptors)
    out = blob + bytes([len(descriptors)])
    bodies = b""
    for kind, nxt, err, data in descriptors:
        out += bytes([kind, 0, nxt, err]) + offset.to_bytes(4, "big") + len(data).to_bytes(4, "big")
        bodies += data
        offset += len(data)
    return out + bodies


def one_image(size, fill=0x5A):
    return s.parse_firmware(make_file(body=bytes([fill]) * size))


# --------------------------------------------------------------------------
# Framing

def test_crc_check_value_from_spec():
    assert s.crc16(b"123456789") == 0x31C3


def test_byte_stuffing_example_from_spec():
    assert s.stuff(bytes.fromhex("49044C558A059B92")) == bytes.fromhex("4905044C05558A05059B92")


def test_encoded_frames_match_the_spec_layout():
    assert s.encode_frame(0x03) == spec_frame(b"\x03\x00\x00")
    payload = bytes([0x55, 0x04, 0x05, 0x00, 0xFF])
    assert s.encode_frame(0x31, payload) == spec_frame(b"\x31\x00\x05" + payload)


def test_protocol_constants_match_the_spec():
    assert (s.STX, s.ETX, s.DLE) == (0x55, 0x04, 0x05)
    assert (s.CMD_RESEND_LAST, s.CMD_RESET, s.CMD_CONNECT) == (0x01, 0x02, 0x03)
    assert (s.CMD_GET_VERSION, s.CMD_GET_DEV_ID, s.CMD_GET_HW_REV) == (0x06, 0x07, 0x08)
    assert (s.CMD_GET_SERIAL, s.CMD_GET_DEVICE_NAME, s.CMD_GET_FW_STATUS) == (0x0A, 0x0B, 0x0F)
    assert (s.CMD_START_UPLOAD, s.CMD_SEND_CHUNK) == (0x30, 0x31)
    assert (s.ERR_CRC, s.ERR_UNKNOWN_COMMAND, s.ERR_VERIFICATION) == (0x01, 0x10, 0x90)
    assert (s.IMAGE_NORMAL, s.IMAGE_TOLERATE_ERRORS, s.IMAGE_VALIDATION) == (0x00, 0x01, 0x10)


def test_scanner_finds_frame_in_noise_and_needs_two_stx():
    scanner = s.FrameScanner()
    frame = spec_frame(bytes([0x46, 2, 4, 4]))
    stream = b"ELM327 v1.4b\r\r>" + frame[1:] + b"junk" + frame + b"more"
    bodies = [b for b in (scanner.feed(x) for x in stream) if b is not None]
    assert len(bodies) == 1
    assert s.decode_response(bodies[0]) == s.Response(True, 0x06, b"\x04\x04")


def test_decode_response_rejects_bad_crc_length_and_flags():
    def body(raw):
        return bytes(raw) + spec_crc(raw).to_bytes(2, "big")

    good = body([0x46, 2, 4, 4])
    assert s.decode_response(good) == s.Response(True, 0x06, b"\x04\x04")
    assert s.decode_response(body([0x86, 1, 0x50])) == s.Response(False, 0x06, b"\x50")
    assert s.decode_response(good[:-1] + bytes([good[-1] ^ 1])) is None
    assert s.decode_response(body([0x46, 3, 4, 4])) is None
    assert s.decode_response(body([0x06, 2, 4, 4])) is None
    assert s.decode_response(body([0xC6, 2, 4, 4])) is None


# --------------------------------------------------------------------------
# Firmware file

def test_parse_file_without_descriptors_is_one_image():
    fw = s.parse_firmware(make_file())
    assert fw.device_ids == (0x2232,)
    assert len(fw.images) == 1
    assert fw.images[0].offset == 12 and len(fw.images[0].data) == 2560
    assert fw.images[0].next_index is None


def test_parse_file_with_descriptor_chain():
    fw = s.parse_firmware(make_file(descriptors=[
        (0x10, 0xFF, 1, b"A" * 32),
        (0x00, 0xFF, 0xFF, b"B" * 48),
    ]))
    assert [i.data for i in fw.images] == [b"A" * 32, b"B" * 48]
    assert fw.images[0].error_index == 1 and fw.images[1].error_index is None


@pytest.mark.parametrize("blob", [
    b"NOTFW",
    b"STNFWv04\x01\x22\x32\x00data",
    b"STNFWv05\x00\x00data",
    b"STNFWv05\x01\x22",
    b"STNFWv05\x01\x22\x32\x00",
    b"STNFWv05\x01\x22\x32\x01" + bytes([0x00, 0, 0xFF, 0xFF]) + (4).to_bytes(4, "big") + (4).to_bytes(4, "big") + b"data",
    b"STNFWv05\x01\x22\x32\x01" + bytes([0x07, 0, 0xFF, 0xFF]) + (24).to_bytes(4, "big") + (4).to_bytes(4, "big") + b"data",
    b"STNFWv05\x01\x22\x32\x01" + bytes([0x00, 0, 0xFF, 0xFF]) + (24).to_bytes(4, "big") + (9).to_bytes(4, "big") + b"data",
    b"STNFWv05\x01\x22\x32\x01" + bytes([0x00, 0, 0x03, 0xFF]) + (24).to_bytes(4, "big") + (4).to_bytes(4, "big") + b"data",
])
def test_parse_rejects_bad_files(blob):
    with pytest.raises(s.FirmwareFileError):
        s.parse_firmware(blob)


def test_parse_rejects_cycle():
    with pytest.raises(s.FirmwareFileError):
        s.parse_firmware(make_file(descriptors=[(0x00, 1, 0xFF, b"A" * 16), (0x00, 0, 0xFF, b"B" * 16)]))


def test_real_firmware_file_if_present():
    path = pathlib.Path(__file__).resolve().parent.parent / "local/firmware/5.13.1-stn2232/obdlink_ex-5.13.1-stn2232.bin"
    if not path.exists():
        pytest.skip("firmware not downloaded")
    fw = s.parse_firmware(path.read_bytes())
    assert fw.device_ids == (0x2232,)
    assert len(fw.images) == 1 and len(fw.images[0].data) % 16 == 0


# --------------------------------------------------------------------------
# Connect and device information

def test_connect_and_read_info():
    device = FakeDevice()
    boot = connected(device)
    info = boot.read_info()
    assert device.lines.count(b"ATZ") == 1
    assert info == s.DeviceInfo((4, 4), 0x2232, "OBDLink EX", "2.7.1", "12345678", True, "5.6.0")
    assert boot.reset() is True
    device.sleep(0.5)
    device.write(b"")
    assert device.mode == "startup" or device.mode == "firmware"
    device.write(b"\r")
    assert device.mode == "firmware"


def test_connect_must_land_inside_the_startup_window():
    device = FakeDevice()
    device.STARTUP_WINDOW = 0.06
    connected(device)
    assert device.mode == "bootloader"


def test_connect_when_already_in_bootloader_does_not_send_atz():
    device = FakeDevice()
    device.firmware_valid = False
    device._restart()
    device.sleep(1.0)
    connected(device)
    assert device.mode == "bootloader" and device.lines == []


def test_connect_fails_cleanly_when_nothing_answers():
    device = FakeDevice()
    device.mode = "dead"
    with pytest.raises(s.ConnectError):
        session(device).connect()


def test_connect_retries_the_reset():
    device = FakeDevice()
    device.ignore_atz = 2
    connected(device)
    assert device.mode == "bootloader" and device.lines.count(b"ATZ") == 3


def test_bootloader_without_newer_commands_is_tolerated():
    device = FakeDevice()
    device.old_command_set = True
    info = connected(device).read_info()
    assert info.min_firmware_version is None and info.device_id == 0x2232


def test_failure_after_connect_puts_device_back_into_firmware():
    device = FakeDevice()
    device.lose_request[0x05] = 1000
    with pytest.raises(s.LinkError):
        session(device).connect()
    assert 0x02 in device.commands


def test_reset_is_retried_when_unanswered():
    device = FakeDevice()
    boot = connected(device)
    device.lose_request[0x02] = 1
    assert boot.reset() is True
    device.lose_request[0x02] = 1000
    boot = connected(device)
    assert boot.reset() is False


def test_interrupt_while_connecting_sends_the_device_back_to_firmware():
    device = FakeDevice()
    boot = session(device)
    original = boot._sleep

    def sleep(seconds):
        if seconds == 0.15:
            raise KeyboardInterrupt
        original(seconds)

    boot._sleep = sleep
    with pytest.raises(KeyboardInterrupt):
        boot.connect()
    assert device.commands[-1] == 0x02 and device.timeout == 0.02


def test_no_answer_at_all_sends_nothing_but_connect_attempts():
    device = FakeDevice()
    device.ignore_atz = 1000
    with pytest.raises(s.ConnectError):
        session(device).connect()
    assert all(b"\x02\x00\x00" not in line for line in device.lines)


def test_connect_restores_port_timeout():
    device = FakeDevice()
    connected(device)
    assert device.timeout == 0.02


# --------------------------------------------------------------------------
# Upload

def test_upload_writes_exact_image_in_expected_chunks():
    device = FakeDevice()
    firmware = s.parse_firmware(make_file(body=bytes(range(256)) * 20 + b"\xAA" * 16))
    boot = connected(device)
    seen = []
    boot.upload(firmware, progress=lambda image, done, total: seen.append((done, total)))
    assert bytes(device.images[0]) == firmware.images[0].data
    assert seen == [(n, 6) for n in range(1, 7)]
    assert device.chunk_writes == 6
    assert boot.firmware_valid()


def test_upload_clamps_chunk_to_device_maximum_and_keeps_alignment():
    device = FakeDevice(max_chunk=250)
    firmware = s.parse_firmware(make_file(body=b"\x55\x04\x05\x00" * 300))
    boot = connected(device)
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 5  # 1200 bytes in chunks of 240


def test_two_chained_images_are_both_uploaded():
    device = FakeDevice()
    firmware = s.parse_firmware(make_file(descriptors=[(0x00, 1, 0xFF, b"A" * 32), (0x00, 0xFF, 0xFF, b"B" * 48)]))
    connected(device).upload(firmware)
    assert [bytes(i) for i in device.images] == [b"A" * 32, b"B" * 48]


def test_lost_chunk_reply_is_recovered_without_writing_the_chunk_twice():
    device = FakeDevice()
    firmware = one_image(4096)
    boot = connected(device)
    device.lose_reply[0x31] = 1
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 4
    assert device.commands.count(0x01) == 1 and device.commands.count(0x31) == 4


@pytest.mark.parametrize("lost_requests", [1, 2])
def test_lost_chunk_request_is_sent_again(lost_requests):
    device = FakeDevice()
    firmware = one_image(4096)
    boot = connected(device)
    device.lose_request[0x31] = lost_requests
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 4


def test_lost_request_for_a_later_chunk_is_sent_again_not_skipped():
    device = FakeDevice()
    firmware = one_image(8192)
    boot = connected(device)
    device.lose_chunk_requests = {3, 6}
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 8


def test_lost_start_upload_request_is_sent_again():
    device = FakeDevice()
    firmware = one_image(2048)
    boot = connected(device)
    boot.read_info()
    device.lose_request[0x30] = 1
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data


def test_lost_status_reply_is_recovered():
    device = FakeDevice()
    boot = connected(device)
    boot.upload(one_image(1024))
    device.lose_reply[0x0F] = 1
    assert boot.firmware_valid() is True


def test_crc_nack_resends_the_packet():
    device = FakeDevice()
    firmware = one_image(2048)
    boot = connected(device)
    device.crc_nack[0x31] = 2
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.commands.count(0x01) == 0


def test_garbled_reply_is_fetched_again_with_resend_last():
    device = FakeDevice()
    firmware = one_image(2048)
    boot = connected(device)
    device.garble_reply[0x31] = 1
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 2 and device.commands.count(0x01) == 1


def test_crc_error_on_resend_last_does_not_send_the_chunk_twice():
    device = FakeDevice()
    firmware = one_image(4096)
    boot = connected(device)
    device.garble_reply[0x31] = 1
    device.crc_nack[0x01] = 1
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 4 and device.commands.count(0x31) == 4


def test_replayed_crc_nack_ends_with_the_packet_being_sent_again():
    device = FakeDevice()
    firmware = one_image(4096)
    boot = connected(device)
    device.replay_crc_nack = True
    device.crc_nack[0x31] = 1
    device.lose_crc_nack = 1
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 4


def test_duplicated_reply_is_not_taken_for_the_next_chunk():
    device = FakeDevice()
    firmware = one_image(4096)
    boot = connected(device)
    device.duplicate_reply[0x31] = 3
    boot.upload(firmware)
    assert bytes(device.images[0]) == firmware.images[0].data
    assert device.chunk_writes == 4 and device.commands.count(0x31) == 4


def test_retries_are_bounded():
    device = FakeDevice()
    boot = connected(device)
    device.lose_request[0x06] = 1000
    with pytest.raises(s.LinkError):
        boot.request(0x06, reply_len=2, timeout=0.5)
    assert 1000 - device.lose_request[0x06] <= 6


def test_authentication_error_stops_the_upload():
    device = FakeDevice()
    device.nack[0x31] = (1, 0x50)
    boot = connected(device)
    with pytest.raises(s.NackError) as caught:
        boot.upload(one_image(4096))
    assert caught.value.code == 0x50
    assert device.chunk_writes == 1 and not device.firmware_valid


def test_malformed_status_reply_is_never_read_as_valid():
    device = FakeDevice()
    boot = connected(device)
    device.empty_status = True
    with pytest.raises(s.LinkError):
        boot.firmware_valid()


def test_interrupted_upload_can_be_restarted():
    device = FakeDevice()
    firmware = one_image(8192)
    boot = connected(device)
    device.unplug_at_chunk = 2
    with pytest.raises(s.LinkError):
        boot.upload(firmware)
    assert not device.firmware_valid

    device._restart()  # replugged: without valid firmware it waits for Connect
    device.sleep(1.0)
    device.unplug_at_chunk = None
    device.lines.clear()
    boot = connected(device)
    assert device.lines == []
    assert boot.read_info().firmware_valid is False
    boot.upload(firmware)
    assert bytes(device.images[-1]) == firmware.images[0].data and boot.firmware_valid()


def validation_then_normal():
    return s.parse_firmware(make_file(descriptors=[(0x10, 0xFF, 1, b"A" * 32), (0x00, 0xFF, 0xFF, b"B" * 48)]))


def test_validation_image_falls_through_to_error_image_on_verification_error():
    device = FakeDevice()
    device.nack[0x31] = (0, 0x90)
    boot = connected(device)
    original = device._chunk

    def chunk(data):
        if len(device.images) == 2:
            device.nack.clear()
        original(data)

    device._chunk = chunk
    boot.upload(validation_then_normal())
    assert bytes(device.images[-1]) == b"B" * 48


def test_validation_image_does_not_fall_through_on_other_errors():
    device = FakeDevice()
    device.nack[0x31] = (0, 0x80)
    with pytest.raises(s.NackError):
        connected(device).upload(validation_then_normal())
    assert len(device.images) == 1


def test_normal_image_does_not_fall_through_on_verification_error():
    device = FakeDevice()
    device.nack[0x31] = (0, 0x90)
    firmware = s.parse_firmware(make_file(descriptors=[(0x00, 1, 0xFF, b"A" * 32), (0x00, 0xFF, 0xFF, b"B" * 48)]))
    with pytest.raises(s.NackError):
        connected(device).upload(firmware)


# --------------------------------------------------------------------------
# Command line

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


def settle(device):
    device.sleep(1.0)
    device.write(b"\r")
    return device.mode


def test_cli_dry_run_writes_nothing_and_restores_firmware(cli, capsys):
    device, run = cli
    assert run("update", "FILE") == 0
    assert "Dry run" in capsys.readouterr().out
    assert 0x30 not in device.commands and 0x31 not in device.commands
    assert settle(device) == "firmware" and device.closed


def test_cli_refuses_file_for_another_device(cli, capsys):
    device, run = cli
    assert run("update", "FILE", "--execute", device_ids=(0x2230, 0x2231)) == 1
    assert "nothing written" in capsys.readouterr().err
    assert 0x30 not in device.commands
    assert settle(device) == "firmware"


def test_cli_refuses_unknown_bootloader_major_unless_forced(cli, capsys):
    device, run = cli
    device.bootloader = (7, 0)
    assert run("update", "FILE", "--execute") == 1
    assert "untested" in capsys.readouterr().err and 0x30 not in device.commands
    settle(device)
    assert run("update", "FILE", "--execute", "--force") == 0
    assert bytes(device.images[0]) == b"\x77" * 4096


def test_cli_execute_flashes_verifies_and_reports_new_firmware(cli, capsys):
    device, run = cli
    device.firmware_version = "5.13.1"
    assert run("update", "FILE", "--execute") == 0
    out = capsys.readouterr().out
    assert bytes(device.images[0]) == b"\x77" * 4096
    assert "confirms the firmware is valid" in out and "v5.13.1" in out
    assert device.commands[-2:] == [0x0F, 0x02]
    assert device.mode == "firmware" and device.closed


def test_cli_reports_failure_when_bootloader_says_firmware_is_invalid(cli, capsys):
    device, run = cli
    original = device._chunk

    def chunk(data):
        original(data)
        device.firmware_valid = False

    device._chunk = chunk
    assert run("update", "FILE", "--execute") == 1
    assert "not valid" in capsys.readouterr().err
    assert 0x02 not in device.commands


def test_cli_refused_upload_restarts_adapter_with_old_firmware(cli, capsys):
    device, run = cli
    device.refuse_start_upload = 0xA4
    assert run("update", "FILE", "--execute") == 1
    err = capsys.readouterr().err
    assert "firmware version error" in err and "existing firmware is still valid" in err
    assert "--recover --execute" not in err
    assert settle(device) == "firmware"


def test_cli_lost_reset_acknowledgement_is_not_reported_as_a_problem(cli, capsys):
    device, run = cli
    device.lose_reply[0x02] = 1
    assert run("update", "FILE") == 0
    assert "warning" not in capsys.readouterr().err
    assert settle(device) == "firmware"
    assert s.firmware_command(device, "ATE0") == "OK"


def test_cli_failure_after_first_chunk_never_restarts_the_adapter(cli, capsys):
    device, run = cli
    device.nack[0x31] = (2, 0x80)
    assert run("update", "FILE", "--execute") == 1
    assert "--recover --execute" in capsys.readouterr().err
    assert 0x02 not in device.commands and device.mode == "bootloader"


def test_cli_warns_when_reset_is_never_acknowledged(cli, capsys):
    device, run = cli
    device.lose_request[0x02] = 1000
    assert run("update", "FILE") == 0
    assert "may still be in its bootloader" in capsys.readouterr().err


@pytest.mark.parametrize("raises", [False, True])
def test_cli_unplug_mid_upload_gives_recovery_advice(cli, capsys, raises):
    device, run = cli
    device.unplug_at_chunk = 1
    device.unplug_raises = raises
    assert run("update", "FILE", "--execute") == 1
    assert "--recover --execute" in capsys.readouterr().err


def test_cli_ctrl_c_mid_upload_gives_recovery_advice(cli, capsys):
    device, run = cli
    device.interrupt_at_chunk = 2
    assert run("update", "FILE", "--execute") == 1
    err = capsys.readouterr().err
    assert "interrupted" in err and "--recover --execute" in err


def test_cli_info_leaves_device_running_firmware(cli, capsys):
    device, run = cli
    assert run("info") == 0
    out = capsys.readouterr().out
    assert "STN2232 v5.10.3" in out and "0x2232" in out and "Min firmware: 5.6.0" in out
    assert 0x30 not in device.commands
    assert settle(device) == "firmware"


def test_cli_rejects_bad_chunk_size(cli):
    _, run = cli
    with pytest.raises(SystemExit):
        run("update", "FILE", "--chunk-size", "100")


def test_firmware_command_strips_echo_and_prompt(cli):
    device, _ = cli
    assert s.firmware_command(device, "ATE0") == "OK"
    assert s.firmware_command(device, "STDIX").splitlines()[1] == "Firmware:     STN2232 v5.10.3"
    device.mode = "dead"
    assert s.firmware_command(device, "STDIX", timeout=0.5) is None


def test_find_port(monkeypatch):
    adapter = s.SerialPortInfo("/dev/cu.usbserial-1", 0x0403, 0x6015, "OBDLink EX")
    other = s.SerialPortInfo("/dev/cu.usbserial-2", 0x10C4, 0xEA60, "CP2102")
    ports = [adapter, other]
    monkeypatch.setattr(s, "list_serial_ports", lambda: list(ports))
    assert s.find_port(None) == "/dev/cu.usbserial-1"
    assert s.find_port("/dev/cu.usbserial-1") == "/dev/cu.usbserial-1"
    with pytest.raises(s.StnError):
        s.find_port("/dev/cu.usbserial-2")
    with pytest.raises(s.StnError):
        s.find_port("/dev/x")
    ports[:] = [other]
    with pytest.raises(s.StnError):
        s.find_port(None)
    ports[:] = [adapter, s.SerialPortInfo("/dev/cu.usbserial-3", 0x0403, 0x6015, "")]
    with pytest.raises(s.StnError):
        s.find_port(None)
