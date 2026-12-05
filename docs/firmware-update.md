# Updating OBDLink EX firmware from macOS

OBD Solutions ships a firmware updater for Windows and an Android app. This repo has a
macOS updater, `tools/stnflash.py`, that speaks the same STN bootloader protocol over the
adapter's USB serial port.

## Quick start

No driver install is needed. macOS binds its built-in FTDI driver and the adapter appears
as `/dev/cu.usbserial-<serial>`. The adapter is powered from USB, so it does not need to be
plugged into a car.

```sh
# What is in a firmware file (no device needed)
uv run tools/stnflash.py inspect local/firmware/5.13.1-stn2232/obdlink_ex-5.13.1-stn2232.bin

# Device details from firmware and from the bootloader (restarts the adapter, flashes nothing)
uv run tools/stnflash.py info

# Dry run: enter the bootloader, check the file fits, leave again (restarts the adapter, flashes nothing)
uv run tools/stnflash.py update local/firmware/5.13.1-stn2232/obdlink_ex-5.13.1-stn2232.bin

# Flash
uv run tools/stnflash.py update local/firmware/5.13.1-stn2232/obdlink_ex-5.13.1-stn2232.bin --execute
```

Options:

- `--port /dev/cu.usbserial-XXXX`: select a port when more than one USB serial device is
  attached.
- `--baud N`: the baud rate the firmware is set to, if it has been changed from 115200
  with `STSBR`. The tool needs this to send `ATZ`; the bootloader itself detects the rate.
- `--chunk-size N` (`update`): bytes per chunk, a multiple of 16, default 1024.
- `--force` (`update`): allow a bootloader major version other than 2, 3 or 4.
- `-v` (before the subcommand): log protocol steps.

`info` and `update` reset the adapter with `ATZ`, so settings that are not saved to its
non-volatile memory return to their defaults.

Close anything else that has the port open (FORScan in a VM, a serial terminal, another
script) before running the tool.

## Getting firmware

Firmware is published at <https://www.scantool.net/scantool/downloads/firmware-updates>.
The EX has three chip variants and each has its own file. Pick the one that matches what
`STI` or `stnflash.py info` reports:

| Chip    | Device ID | 5.13.1 download |
| ------- | --------- | --------------- |
| STN2230 | 0x2230    | `https://www.scantool.net/scantool/downloads/767/obdlink_ex-5.13.1-stn2230.zip` |
| STN2231 | 0x2231    | `https://www.scantool.net/scantool/downloads/769/obdlink_ex-5.13.1-stn2231.zip` |
| STN2232 | 0x2232    | `https://www.scantool.net/scantool/downloads/771/obdlink_ex-5.13.1-stn2232.zip` |

The device IDs for 0x2230 and 0x2231 are inferred from the naming pattern; only 0x2232 has
been read from a device. Each zip holds the `.bin`, a changelog, and a link to the Windows
updater. Unzip each release into its own folder under `local/firmware/`. That folder is not
tracked by git: the firmware is the vendor's to distribute.

Checksums of the two STN2232 releases as downloaded (SHA-256):

| File | SHA-256 |
| ---- | ------- |
| `obdlink_ex-5.13.1-stn2232.bin` | `974e18813b5287dd79c583a2f87324fbad0b51bd45b3ef273646d79f4c30732b` |
| `obdlink_ex-5.10.3-stn2232.bin` | `12c939f0152bf233ab42199a0203e8bbb5f09a5b44509c648a6b2812aff9dd3a` |

The vendor publishes no checksums, so these only prove a file is the one that was
downloaded here over HTTPS.

## What protects the adapter

What the vendor states about the device (bootloader specification for version 2.x, and the
README of the current Windows updater). None of it has been put to the test here: the one
update run on bootloader 4.4 went through without a fault.

- The bootloader lives in a protected boot block, separate from the firmware.
- Firmware images are encrypted and checked by the bootloader. An image for the wrong
  device, or a corrupted one, is rejected with an authentication error, in most cases
  within the first few packets and before the old firmware is touched.
- An interrupted update leaves the device waiting in its bootloader, where the update can
  be run again.

What the tool does:

- It refuses to start an upload unless the device ID read from the bootloader is listed in
  the firmware file (tested).
- After the upload it asks the bootloader whether the firmware is valid. It reports success
  only on a well-formed "valid" answer (tested).
- If an upload fails before any chunk was accepted and the bootloader still reports valid
  firmware, the old firmware is untouched: the tool restarts the adapter and says so. Once
  any chunk has been accepted it leaves the adapter in its bootloader and prints the
  recovery steps below (tested).
- It runs `caffeinate` to stop the Mac from idle-sleeping during the upload (not covered by
  tests). Closing the lid can still put the Mac to sleep, so leave it open.

## If an update is interrupted

By the vendor's description, an interrupted upload leaves the adapter without valid
firmware, waiting in its bootloader indefinitely, including after being unplugged. It does
not answer AT commands in that state. To recover, plug it in and run the same
`update ... --execute` command again. The tool first checks for a device that is already
waiting in its bootloader. `info` shows `Firmware: NOT VALID` for a device in this state.

When an upload fails, is unplugged, or is stopped with Ctrl-C, the tool exits with status 1
and prints this advice. If re-running keeps failing, the fallback is the vendor's updater
on Windows, or the OBDLink Android app over a USB OTG cable.

Flashing an older release uses the same command and has not been tried. The bootloader has
a firmware version error code, so it may refuse a release that is too old. `info` prints
the bootloader's minimum firmware version when it reports one; this adapter reports none.

## How it works

Sources: the published "STN Bootloader Firmware Update Specification" (STNBLA, 2011, written
for bootloader 2.x, <https://www.scantool.net/downloads/111/stn_bl.pdf>), and the behaviour of
the vendor's STN Firmware Updater 3.0.9 for commands and timings added after that
specification. The status section lists which parts have run against a real adapter.

### Modes

The device has three modes. After any reset it sits in startup mode for about 200 ms. A
Connect command received in that window puts it in bootloader mode until the next reset.
Otherwise it starts the firmware, if the firmware is valid, or keeps waiting for Connect
if it is not.

### Serial link

8 data bits, no parity, 1 stop bit. The bootloader detects the baud rate from the first
start byte of each packet and answers at the same rate. The tool stays at 115200, the
firmware's default, for the whole session. The vendor's updater switches to 2,000,000 baud
for the upload on an EX, which is only faster.

### Packets

```
<STX><STX> body <ETX>          STX = 0x55, ETX = 0x04, DLE = 0x05

command body:   <command> <length hi> <length lo> [data] <crc hi> <crc lo>
response body:  <flags|command> <length> [data] <crc hi> <crc lo>
```

- Inside the body, any byte equal to STX, ETX or DLE is preceded by DLE (byte stuffing).
- The CRC is CRC-16/XMODEM (polynomial 0x1021, initial value 0, no reflection) over the
  body before stuffing. A received body, CRC included, checks to zero.
- All multi-byte values are big-endian.
- Response flags are the top two bits: `0x40` is ACK, `0x80` is NACK. A NACK carries one
  data byte, the error code. A NACK with command 0 reports a link error (the device could
  not tell which command it received).
- There may be no more than 200 ms between bytes of a command by default.

### Commands

| Code | Name | Data sent | ACK data |
| ---- | ---- | --------- | -------- |
| 0x01 | ResendLast | none | the previous response again |
| 0x02 | Reset | none | none; device restarts |
| 0x03 | Connect | none | none |
| 0x05 | SetCommParams | inter-byte timeout in ms (2 bytes) | none |
| 0x06 | GetVersion | none | bootloader major, minor |
| 0x07 | GetDevID | none | device ID (2 bytes) |
| 0x08 | GetHWRev | none | major, minor (older bootloaders) |
| 0x0A | GetSerialNumber | none | ASCII, 8 characters |
| 0x0B | GetDeviceName | none | ASCII, zero padded to 32 bytes |
| 0x0D | GetDeviceNameEx | none | ASCII, up to 64 bytes (bootloader 2.10 and later) |
| 0x0F | GetFWStatus | none | 0 = no valid firmware, anything else = valid |
| 0x22 | GetAssemblyRev | none | major, minor, patch (bootloader 2.17+ within 2.x, and 3.8 and later) |
| 0x2E | GetMinFwVer | none | empty, or major, minor, patch and one more byte |
| 0x30 | StartUpload | image size (3 bytes), mode 0x01 | maximum chunk size (2 bytes) |
| 0x31 | SendChunk | chunk number (2 bytes), chunk data | the chunk number |

The bootloader reports the last 8 characters of the serial number; the firmware's `STSN`
reports all 12.

### Error codes

| Code | Meaning |
| ---- | ------- |
| 0x01 | CRC error. Send the packet again. |
| 0x02 | Packet too long |
| 0x10 | Unknown command |
| 0x11 | Invalid command format |
| 0x30 | Sequence error (chunk out of order, SendChunk before StartUpload, too many bytes) |
| 0x50 | Authentication error (wrong or corrupted firmware image) |
| 0x80 | Programming error. Reset and upload again. |
| 0x90 | Verification error |
| 0xA4 | Firmware version error |

### Firmware file

```
"STNFWv" "05"
<device ID count> <device ID, 2 bytes> ...
<descriptor count> <descriptor, 12 bytes> ...
image data
```

Descriptor: image type, reserved byte, next image index, error image index, absolute file
offset (4 bytes), size (4 bytes). An index of 0xFF means none. Image types are 0x00 normal,
0x01 normal tolerating errors, and 0x10 validation (on a verification error, continue with
the error image instead of failing). The tool uploads type 0x01 exactly like type 0x00, as
the vendor's updater does.

A descriptor count of zero means the rest of the file is one normal image. Both STN2232
releases listed above have that shape: a 12 byte header for device 0x2232 followed by a single image.

### Update sequence

1. Parse the file.
2. Send Connect for 300 ms in case the device is already waiting in its bootloader.
3. Otherwise send `??` and a carriage return and wait for the prompt, so the firmware's
   input line is empty. Send `ATZ`, wait 25 ms, then send Connect every 25 ms until the
   bootloader acknowledges (for up to 1 s, with up to three resets).
4. Send SetCommParams to relax the inter-byte timeout to 500 ms. Older bootloaders reject
   it as an unknown command, which is fine.
5. Read version, device ID, name, revision, serial number, firmware status and minimum
   firmware version.
6. Stop unless the device ID is listed in the file.
7. For each image: StartUpload, then SendChunk with consecutive chunk numbers from 0. Chunks
   are a multiple of 16 bytes, at most the size StartUpload returned, 1024 by default.
8. GetFWStatus must report valid firmware.
9. Reset, then ask the new firmware for its identity with `STDIX`.

Error recovery inside a session, for every command except Reset (which is simply sent up
to twice):

- A CRC NACK sends the packet again. If the NACK answered a ResendLast, the ResendLast is
  repeated once first.
- A missing or unreadable reply sends ResendLast instead of the original packet, so a
  chunk whose acknowledgement was lost is not written twice.
- If ResendLast only brings back the reply to an earlier command, the device never received
  the packet, and the packet is sent again. For SendChunk, a reply echoing a different
  chunk number counts as an earlier reply.
- A reply with the wrong payload length is treated as unreadable.
- A command gets five retries in total, shared between these cases, before the update fails.
- Input left over from an earlier exchange is discarded before each new command.

## Status

Tested on OBDLink EX r2.7.1, STN2232, bootloader 4.4, macOS on Apple Silicon:

- Run against the real adapter: `inspect`, `info`, the `update` dry run, and a full update
  from 5.10.3 to 5.13.1. The update wrote one 106,960 byte image in 105 chunks of 1024
  bytes at 115200 baud in about 14 seconds, with no retries, and the adapter restarted on
  the new firmware.
- Run only against the simulated device in `tests/`: the recovery paths listed above,
  multi-image files, a refused upload, and recovery of an interrupted update. The error
  codes injected are 0x01, 0x10, 0x50, 0x80, 0x90 and 0xA4.
- Never sent by the tool to this adapter: GetHWRev and GetDeviceName, which are for older
  bootloaders.

The simulated device shares no code or constants with the tool. It follows the
specification, plus the vendor updater's behaviour for the commands the specification
lacks (0x05, 0x0D, 0x22, 0x2E). Its replies are instantaneous, so late replies are not
tested, and it assumes firmware becomes invalid at StartUpload.

Run the tests with:

```sh
uv run --with pytest python -m pytest -q tests
```
