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

# Flash, with the file pinned to a SHA-256 you trust (see "Checking the firmware file")
uv run tools/stnflash.py update local/firmware/5.13.1-stn2232/obdlink_ex-5.13.1-stn2232.bin \
    --sha256 <64 hex digits> --execute
```

Options:

- `--port /dev/cu.usbserial-XXXX`: name the adapter's port. Needed when more than one port
  has the adapter's USB ID, and always with `--recover`. See "Which port the tool talks to".
- `--recover` (with `--port`): the adapter on that port is waiting in its bootloader and
  cannot say what it is. See "If an update is interrupted".
- `--baud N`: the baud rate the firmware is set to, if it has been changed from 115200
  with `STSBR`. The tool needs this to talk to the firmware; the bootloader itself detects
  the rate.
- `--sha256 HEX` (`update`): refuse the file unless this is its SHA-256. Without it,
  `--execute` asks for confirmation first, which needs a terminal. An unattended run needs
  `--sha256`.
- `--chunk-size N` (`update`): bytes per chunk, a multiple of 16, default 1024.
- `--force` (`update`): allow a bootloader major version other than 2, 3 or 4. That is all
  it does. It does not skip the device ID check, the checks on the file, `--sha256`, the
  confirmation, the checks on the port, or the check that the firmware is valid after the
  upload (all tested).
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

## Checking the firmware file

A truncated or damaged file is the likeliest way for this tool to leave an adapter without
firmware, so `update` checks the file before it opens the port. A file that fails a check
is refused and nothing is sent. `inspect` runs the checks that need neither a chunk size
nor an adapter.

What the file format lets the tool check (all tested):

- The `STNFWv05` signature and version, and a complete header.
- Every image lies inside the file, is not empty, and fits the 3 byte size field of
  StartUpload.
- Every image is a multiple of 16 bytes. The bootloader takes chunks in multiples of 16
  bytes, and both STN2232 releases are a multiple of 16 bytes long after their header. Of
  the ways a download can be cut short, 15 in 16 fail this check.
- A file with image descriptors that is too short is refused, because an image then lies
  outside it. Bytes after the last image are reported as a warning and not refused: they
  belong to no image, are never uploaded, and the specification does not say that a file
  ends at its last image.
- Image links point at images that exist and do not loop.
- The image can be numbered in chunks of the chosen size (at most 65536 chunks).
- The device ID read from the bootloader is listed in the file. This needs the adapter, and
  happens after the bootloader is entered and before anything is written.

What the format does not let the tool check:

- **The file has no checksum.** The specification defines none, and the 12 byte header of
  the two STN2232 releases has no room for one. Damaged bytes inside an image cannot be
  seen by the tool.
- **A file without image descriptors has no length.** The image is "the rest of the file",
  so a file cut short on a 16 byte boundary looks complete. Both STN2232 releases have this
  shape.
- The images are encrypted, so the tool cannot look inside them. Only the bootloader can
  tell whether an image is intact, and by the vendor's description it does so "most of the
  time" within the first few packets and before the old firmware is touched. That leaves
  cases where a bad file is rejected after the old firmware is gone. The adapter then waits
  in its bootloader until a good file is flashed.

`--sha256` closes that gap when you have a hash to compare with. `inspect` and `update`
print the SHA-256 of the file. The vendor publishes none, so the value has to come from you:

- the table above, for the two releases it lists, or
- the hash of a download you have reason to trust, recorded when you downloaded it, or
- the hash that `update --execute` prints after a flash that the bootloader confirmed. That
  one is the hash of a file known to be good.

Without `--sha256`, `update --execute` says which of the points above apply to the file,
prints its SHA-256, and asks you to type `flash` before the port is opened. Anything else
stops the run. The question is only asked on a terminal: when input or output is
redirected (a script, `nohup`, a pipe) the tool refuses at once and says to pin the file.
Unattended runs therefore need `--sha256`.

## Which port the tool talks to

`info` and `update` send as little as possible to a port until they know the adapter is on
it. A serial port can have anything behind it: a K-line cable that puts every byte on a
vehicle's bus, a modem, the console of another device.

1. The port must be a USB device with the adapter's IDs, 0403:6015 (FTDI, as stated in the
   README). This is read from the system's list of serial ports, which opens no
   port and sends nothing. With no `--port`, exactly one such port must exist. With several
   or none, the tool stops and lists the serial ports it found. A port named with `--port`
   must be in that list with those IDs. Name it as the list shows it
   (`/dev/cu.usbserial-XXXX` on macOS).
2. Other devices built on the same FTDI chips can have those IDs too, so the first bytes sent
   are an identity query, `STDIX` and a carriage return. It only prints, it changes no
   setting, and it does not start with `AT`, so a modem does not act on it. It is sent a
   second time if nothing answers, because an adapter that is still starting does not hear
   the first one, or if the answer does not name an STN chip, because input left on the
   adapter's line makes the first query unreadable. Firmware that answers but does not
   know `STDIX` is then asked once with `STI`, which has the same properties.
3. Only when an answer names an STN chip (for example `STN2232`) does the tool send
   `ATZ` and Connect packets. If something else answers both queries, the tool stops. If
   nothing answers, the tool stops and prints the `--recover` command.
4. With `--recover --port PORT` and no answer, the tool sends Connect packets for 300 ms
   and nothing else. It never sends `ATZ` on a port where no STN firmware answered.

A port with the adapter's USB IDs that holds some other device therefore receives `STDIX`
and a carriage return twice and, if it answered, `STI` and a carriage return once, at the
baud rate given. That much cannot be
avoided: the USB IDs do not say what is behind the FTDI chip. An adapter of another model
with different USB IDs is refused; see the issues for that.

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

- It refuses a file that fails the checks under "Checking the firmware file" before it
  opens the port (tested).
- It resets only a device whose firmware has named an STN chip, on a port with the
  adapter's USB IDs (tested).
- It refuses to start an upload unless the device ID read from the bootloader is listed in
  the firmware file, with or without `--force` (tested).
- After the upload it asks the bootloader whether the firmware is valid. It reports success
  only on a well-formed "valid" answer (tested).
- If an upload fails before any chunk was sent and the bootloader still reports valid
  firmware, the tool restarts the adapter and says that this is what the bootloader
  reported. From the moment the first chunk is sent it leaves the adapter in its bootloader
  and prints the recovery steps below, whether or not the chunk was acknowledged and
  whatever the bootloader says about its firmware: a chunk whose reply was lost may have
  been written (tested).
- It treats SIGTERM and SIGQUIT like Ctrl-C: the adapter is brought to rest, the port is
  closed, and the state of the adapter and the command to recover are printed. Only the
  first signal stops the tool. Later ones are ignored, so a second Ctrl-C does not cut the
  clean-up or the advice short (tested). Not covered: a first signal that arrives in the
  instant after another failure, before that failure is handled, can still leave only
  "interrupted". After a stop the tool cannot be interrupted again, and with an adapter
  that no longer answers the clean-up can take about 18 seconds.
- SIGHUP (the terminal or the SSH session went away) stops the tool like Ctrl-C until the
  upload starts. From StartUpload until the adapter has been reset it is ignored, and the
  update finishes without the terminal (tested). By the specification an upload that stops
  part way leaves no valid firmware and needs a second complete upload. Finishing takes
  seconds and leaves a working adapter, and with the terminal gone there is nobody to read
  recovery advice.
- Output that cannot be printed, because the terminal went away or a pipe was closed, does
  not stop a pinned update at any point and does not change its exit status (tested, the
  exit status in a child process). Only an error while the port is in use is reported as a
  serial port failure. A confirmation that cannot be shown is a refusal.
- When the terminal went away during an update (SIGHUP), what the tool would have said
  about the outcome is also written to a file next to the firmware file, named after it
  with `.stnflash.txt` added: the recovery advice with its command, or the confirmation
  that the new firmware is valid (tested).
- It runs `caffeinate` to stop the Mac from idle-sleeping during the upload (not covered by
  tests). Closing the lid can still put the Mac to sleep, so leave it open.

## If an update is interrupted

By the vendor's description, an interrupted upload leaves the adapter without valid
firmware, waiting in its bootloader indefinitely, including after being unplugged. It does
not answer AT commands in that state, so it cannot answer the identity query either. You
have to tell the tool that the adapter is there, by naming its port and adding `--recover`:

```sh
uv run tools/stnflash.py update FILE --port /dev/cu.usbserial-XXXX --recover --execute
```

The port still has to have the adapter's USB IDs, which it has in this state too: they come
from the adapter's USB chip, not from its firmware. With `--recover` the tool sends Connect
packets to a port where no firmware answered, and then continues as usual. On an adapter
that is running its firmware, `--recover` changes nothing. `info --port PORT --recover`
shows `Firmware: NOT VALID` for a device in this state. Without `--recover`, both commands
stop after the unanswered identity query and print the command to use.

When an upload fails, is unplugged, or is stopped by Ctrl-C, SIGTERM or SIGQUIT, the tool
exits with status 1 and prints this advice with the exact command for
that run: the same file, port and options, with `--recover`. If that fails in the same way,
download the file again and compare its SHA-256 before another try. If it keeps failing,
the fallback is the vendor's updater on Windows, or the OBDLink Android app over a USB OTG
cable.

What the tool says when it stops, by where it was:

| Stopped | Adapter | What is printed |
| ------- | ------- | --------------- |
| Before the upload, and the adapter left its bootloader or never entered it | As it was | "Nothing was written to the adapter." |
| Before the upload, and the reset was not confirmed | In its bootloader, firmware as it was | "Nothing was written ... may still be in its bootloader: replug it" |
| After StartUpload, before any chunk was sent, and the bootloader says the firmware is still valid | Restarted on the firmware the bootloader called valid | "No chunk was sent, and the bootloader reports that the existing firmware is still valid, so the adapter was restarted" |
| After StartUpload, before any chunk was sent, otherwise | In its bootloader | The recovery advice and command |
| From the first chunk sent until the last chunk is acknowledged | In its bootloader, with part of the new image or, if only a reply was lost, all of it | The recovery advice and command |
| After the last chunk, before the bootloader was asked | The tool asks the bootloader. Valid: reset, as in the last row. Not valid, or no answer: as in the row above | One of the two |
| After the bootloader confirmed the new firmware | New firmware in place. The tool sends the reset if it had not yet | "The new firmware is written and verified" and either "The adapter was restarted" or "may still be in its bootloader: replug it, then run `info`" |

A stop before the upload, or once the new firmware is confirmed, exits with status 130
(Ctrl-C), 129 (SIGHUP), 131 (SIGQUIT) or 143 (SIGTERM). If the terminal went away during an
upload, the update went on without it: read the `.stnflash.txt` file next to the firmware
file, or run `info` to see the version, and if nothing answers,
`info --port PORT --recover`.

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

1. Parse and check the file, compare it with `--sha256` or ask for confirmation, and choose
   the port by its USB IDs. Nothing has been sent at this point.
2. Send `STDIX`, and `STI` if the answer does not name an STN chip. Stop unless an answer
   names an STN chip, or nothing answers and `--recover` was given.
3. Send Connect for 300 ms in case the device is already waiting in its bootloader. With
   `--recover` and no answer to `STDIX`, stop here if no bootloader acknowledges. Otherwise
   send `??` and a carriage return and wait for the prompt, so the firmware's input line is
   empty. Send `ATZ`, wait 25 ms, then send Connect every 25 ms until the bootloader
   acknowledges (for up to 1 s, with up to three resets).
4. Send SetCommParams to relax the inter-byte timeout to 500 ms. Older bootloaders reject
   it as an unknown command, which is fine.
5. Read version, device ID, name, revision, serial number, firmware status and minimum
   firmware version.
6. Stop unless the device ID is listed in the file.
7. For each image: StartUpload, then SendChunk with consecutive chunk numbers from 0. Chunks
   are a multiple of 16 bytes, at most the size StartUpload returned, 1024 by default.
8. GetFWStatus must report valid firmware.
9. Reset, report the result, then ask the new firmware for its identity.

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
  the new firmware. In those runs the port was found by its name, `ATE0` was sent before
  `STDIX`, and there was no confirmation step.
- Read from the system with the real adapter attached, without opening its port: pyserial
  lists it on macOS as USB 0403:6015 with the product name `OBDLink EX`. Both downloaded
  STN2232 files pass the file checks.
- Run only against the simulated device in `tests/`: choosing the port from a list of
  serial ports, `STDIX` as the first command sent (with echo on and off), the `STI`
  fallback, the refusal of a device that is silent or is not an STN device, `--recover`,
  the confirmation step and `--sha256`, the handling of signals including an update that
  finishes after SIGHUP, every message about the state of the adapter, the recovery paths
  listed above, multi-image files, a refused upload, and recovery of an interrupted update.
  The error codes injected are 0x01, 0x10, 0x50, 0x80, 0x90 and 0xA4.
- Not run at all: the tool against a serial device of another kind. The tests use a
  recorder that stays silent or gives a fixed answer.
- Never sent by the tool to this adapter: GetHWRev and GetDeviceName, which are for older
  bootloaders.

The simulated device shares no code or constants with the tool. It follows the
specification, plus the vendor updater's behaviour for the commands the specification
lacks (0x05, 0x0D, 0x22, 0x2E). Its replies are instantaneous, so late replies are not
tested, and it assumes firmware becomes invalid at StartUpload. Its firmware echoes every
character until `ATE0`, and again after a reset, as the adapter's manual describes. It
prints no start-up text.

Run the tests with:

```sh
uv run --with pytest python -m pytest -q tests
```
