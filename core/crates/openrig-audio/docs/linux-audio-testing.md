# Testing the Linux (ALSA) backend

Two levels:

1. **Functional, in WSL, no hardware.** A private PulseAudio server with a null sink. It tests
   the whole path through ALSA's `pulse` plugin: opening, the poll-driven worker threads,
   rendering, capture, loopback, xrun recovery, the router and the push/pull layers. The
   round-trip latency is measured by cross-correlation.
2. **Real low latency, `hw:` devices.** A USB audio device (the ToneX One, or any USB interface)
   passed from Windows into WSL with `usbipd`. The stock WSL kernel already has the driver as a
   module, so no custom kernel is needed.

Everything below was written on WSL 2 with kernel `6.18.58.1-microsoft-standard-WSL2`, the
kali-linux distro and usbipd-win 5.3.0.

## Build prerequisites

| Distro | ALSA (feature `alsa`) | D-Bus (feature `rtkit`) | Tools |
|---|---|---|---|
| Debian / Ubuntu / Kali | `libasound2-dev` | `libdbus-1-dev` | `pkg-config`, `libasound2-plugins` (pulse plugin), `pulseaudio-utils` (pactl) |
| Fedora | `alsa-lib-devel` | `dbus-devel` | `pkgconf-pkg-config`, `alsa-plugins-pulseaudio` |
| Arch | `alsa-lib` | `dbus` | `pkgconf`, `alsa-plugins`, `libpulse` |

Without the headers, build with `--no-default-features`. You get the stub backend, which lists
no devices and says why.

Use a Linux-only target dir, so the Windows and Linux builds of the same checkout don't
overwrite each other:

```sh
export CARGO_TARGET_DIR=~/openrig-target
cd <checkout>/core                    # e.g. under /mnt/c/... from WSL
cargo test -p openrig-audio --release
```

## 1. Functional test in WSL (PulseAudio null sink)

WSLg ships a PulseAudio server at `/mnt/wslg/PulseServer`, but it isn't always up. When its RDP
sink fails to connect, `pactl info` says "Connection refused". Restarting it needs
`wsl --shutdown`, which stops every distro. A private server needs neither root nor a restart:

```sh
D=~/pa-test; mkdir -p $D
export PULSE_RUNTIME_PATH=$D PULSE_STATE_PATH=$D PULSE_SERVER=unix:$D/native
pulseaudio -n --daemonize=yes --exit-idle-time=-1 --use-pid-file=yes --log-target=file:$D/log.txt \
  -L "module-native-protocol-unix socket=$D/native auth-anonymous=1" \
  -L "module-null-sink sink_name=openrig_null rate=48000 channels=2"
pactl set-default-sink openrig_null
# The null sink renders in blocks of up to 2 s until a stream asks for low latency, so a new
# stream can wait up to that long for its first period. A silent low-latency stream keeps it awake:
pacat --playback --latency-msec=5 --raw --format=s16le --rate=48000 --channels=2 /dev/zero &
```

Leave out the `pacat` line and you'll see the first second of a stream go silent, with the
push/pull xrun counters jump. That's the null sink, not the backend: the same stall shows up
with plain `snd_pcm_writei` calls. Real sinks and PipeWire don't behave like this.

ALSA's `default` PCM follows the pulse server while it runs (`/etc/alsa/conf.d/99-pulse.conf`),
so `default` and `pulse` both reach the null sink. Its monitor is the loopback source.

```sh
cargo run --release -p openrig-audio --example audio_check -- list
cargo run --release -p openrig-audio --example audio_check -- tone pulse
cargo run --release -p openrig-audio --example audio_check -- roundtrip pulse
cargo run --release -p openrig-audio --example audio_check -- roundtrip pulse --buffer 64
cargo run --release -p openrig-audio --example audio_check -- loop pulse pulse   # router; feeds back at -6 dB
cargo test  --release -p openrig-audio -- --ignored --nocapture --test-threads 1   # push + pull hardware tests
```

`roundtrip` plays a 1024-sample noise burst every 0.5 s. It finds each burst in the recording
by cross-correlation and reports the time from handing the burst to the render stream until
reading it back from the capture stream (render 3 periods, capture of the monitor 256 × 3).

Measured 2026-12-08, 3 runs each, 11 bursts per run, no real-time priority (WSL has no rtkit
session):

| Render endpoint, mode, buffer | Period × periods | Round trip min / median / max | Xruns |
|---|---|---|---|
| `pulse`, Low-Latency, Auto | 256 × 3 | 18.7 / 18.7–20.0 / 20.1 ms | 0 |
| `pulse`, Low-Latency, 128 | 128 × 3 | 6.3 / 8.8 / 12.5 ms | 0 |
| `pulse`, Low-Latency, 64 | 64 × 3 | 2.5–3.8 / 6.3–7.8 / 7.5–10.1 ms | 0, 0, 5 (recovered, no stall) |
| `default`, Direct requested | 256 × 3 (runs Low-Latency, says why) | 12.6–20.0 / 18.8–20.0 / 18.8–20.1 ms | 0 |
| `default`, Standard, Auto | 512 × 3 | 26.2 / 32.4 / 32.6 ms | 0 |

Other results from the same session:
- `list`: 43 ms on the first call (ALSA reads its configuration), then 3 ms.
- Opening a stream: about 8–10 ms for render, 3–5 ms for capture.
- The router (`loop`) shut down in 36–41 ms.
- Push and pull hardware tests: 0 xruns after warm-up.

## 2. Real `hw:` devices through usbipd

### What you need
- usbipd-win on Windows (installed: `C:\Program Files\usbipd-win\usbipd.exe`).
- The stock WSL kernel. It ships the USB/IP client (`vhci-hcd`) and USB audio (`snd-usb-audio`,
  which depends on `snd-pcm`, `snd-hwdep` and `snd-usbmidi-lib`) as loadable modules:
  `modinfo snd-usb-audio` shows the file under `/lib/modules/$(uname -r)/kernel/sound/usb/`.
  The ALSA sequencer (`snd-seq`) is **not** built, so ALSA MIDI (midir) still sees no ports in
  WSL. Audio doesn't need it.

### While a device is attached to WSL, Windows loses it
Attaching hands the USB device to the Linux VM. Windows no longer sees it: the Windows OpenRig
app, Windows sound settings and any DAW lose it until you detach. Close the Windows OpenRig app
first. If WSL shuts down, the device goes back to Windows.

### Steps

1. **Find the bus id** (Windows, any prompt):
   ```powershell
   usbipd list
   ```
   On the dev machine: `4-2  1209:a201  ToneX One`, `7-3  14ed:1012  Shure MV7`,
   `1-10  3564:fef0  OBSBOT Tiny Camera, OBSBOT Tiny Audio`. The bus id changes when the device
   moves to another port.

2. **Share it, once per device** (Windows, **elevated** PowerShell, because it changes a system
   setting):
   ```powershell
   usbipd bind --busid 4-2
   ```

3. **Attach it to the distro** (Windows, normal prompt; WSL must be running):
   ```powershell
   usbipd attach --wsl kali-linux --busid 4-2
   ```
   If attaching fails because the USB/IP client is missing, load it in WSL with
   `sudo modprobe vhci-hcd` and attach again.

4. **Load the USB audio driver and check the card** (WSL):
   ```sh
   sudo modprobe snd-usb-audio
   cat /proc/asound/cards          # e.g. " 0 [One            ]: USB-Audio - ToneX One"
   ls -l /dev/snd                  # controlC0, pcmC0D0p, pcmC0D0c ... (group audio)
   id -nG | grep -w audio          # the user must be in the audio group to open them
   ```

5. **Allow real-time priority**, optional but needed for the lowest settings. WSL has no logind
   session, so rtkit refuses (`AccessDenied`). Raise the limit of the current shell instead:
   ```sh
   sudo prlimit --pid $$ --rtprio=95:95
   ulimit -r                       # 95; processes started from this shell inherit it
   ```
   `audio_check roundtrip` should then print `real-time priority: Some(Direct)`, and the status
   note about real-time priority should go away. To make it permanent:
   ```sh
   echo '@audio - rtprio 95' | sudo tee /etc/security/limits.d/audio.conf
   ```
   then restart the distro. That's your call, since it stops what runs in it.

6. **Run the checks** (WSL; keep `PULSE_SERVER` unset or pointing at WSLg, since nothing there
   holds the card):
   ```sh
   cargo run --release -p openrig-audio --example audio_check -- list
   # Outputs / Inputs now include  hw:CARD=One,DEV=0   ToneX One
   cargo run --release -p openrig-audio --example audio_check -- tone hw:CARD=One,DEV=0 --mode direct
   cargo run --release -p openrig-audio --example audio_check -- tone hw:CARD=One,DEV=0 --mode direct --buffer 32
   cargo run --release -p openrig-audio --example audio_check -- loop hw:CARD=One,DEV=0 hw:CARD=One,DEV=0 --mode direct
   ```
   For a measured round trip, use an interface with a cable from its output to its input:
   ```sh
   cargo run --release -p openrig-audio --example audio_check -- roundtrip hw:CARD=X,DEV=0 --in hw:CARD=X,DEV=0 --mode direct
   ```

   What to look for:
   - The PCMs line shows `hw:CARD=…`, not `plughw:` (a `plughw:` note means the card had none of
     F32 / S32 / S24_3LE / S16).
   - The periods are 64 (32 with `--buffer 32`), with 2 periods in Direct and 3 in Low-Latency.
   - The rate is 48000 on the ToneX One.
   - Xruns stay at 0 with real-time priority. Without it, load the CPU and watch them recover
     without a stall.
   - Unplug test: `usbipd detach --busid 4-2` while `loop` runs. The route should report the
     device lost and wait; after `usbipd attach …` it should reopen by itself.
   - USB periods: snd-usb-audio delivers whole USB packets, so a capture read can return more
     than one period. The router tracks real burst sizes, so this is expected.

7. **Give the device back to Windows** (Windows, normal prompt):
   ```powershell
   usbipd detach --busid 4-2
   ```
   `usbipd unbind --busid 4-2` (elevated) undoes step 2 if you no longer want it shareable.

### The busy-card fallback (a real Linux desktop, not WSL)
On a desktop, PipeWire holds the cards it plays through. To test the fallback, play something
(so PipeWire keeps the card open), then:
```sh
cargo run --release -p openrig-audio --example audio_check -- tone hw:CARD=<id>,DEV=0
```
The note should read "<card> is held by the sound server, so it runs through PipeWire". The PCM
should be `pipewire:NODE=alsa_output.…`, found with `pactl -f json list sinks`. Capture with no
node named fails with a message instead of recording a random microphone. With `allow_fallback`
off, the open fails with the "in use by another program" message.

## Helper scripts

- `scripts/wsl/pulse-null-sink.sh start|stop`: a private PulseAudio with one 48 kHz null sink on its own socket (`~/pa-test`), kept awake by a silent low-latency stream.
- `scripts/wsl/cargo.sh <args>`: cargo for the core workspace with a Linux-only target dir, the user-local `libdbus-1-dev` and that PulseAudio socket, e.g. `crates/openrig-audio/scripts/wsl/cargo.sh test -p openrig-audio`.
