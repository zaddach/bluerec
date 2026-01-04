# BlueRec - A2DP Bluetooth Audio Recorder

A Rust command-line application that emulates an A2DP Bluetooth headset to record streamed audio from Bluetooth devices. It supports AVRCP metadata (song titles, artists, track numbers) for automatic file naming and optional MP3 compression.

## Features

- 🎧 **A2DP Sink Emulation**: Acts as a Bluetooth audio receiver (headset/speaker)
- 📝 **AVRCP Metadata Support**: Automatically names recordings using track information
- 🎵 **SBC Codec Support**: Decodes SBC-encoded audio streams
- 💾 **WAV Recording**: Records audio to high-quality WAV files
- 🗜️ **Optional MP3 Compression**: Compress recordings using LAME encoder
- 🖥️ **CLI Interface**: Easy-to-use command-line interface with clap

## Prerequisites

### System Dependencies

You need BlueZ 5.x, D-Bus development libraries, and FFmpeg installed on your Linux system:

```bash
# Debian/Ubuntu
sudo apt-get install bluez libbluetooth-dev libdbus-1-dev pkg-config \
                     libavcodec-dev libavformat-dev libavutil-dev \
                     libavfilter-dev libswscale-dev libswresample-dev \
                     clang

# Fedora/RHEL
sudo dnf install bluez bluez-libs-devel dbus-devel pkgconfig \
                 ffmpeg-devel clang

# Arch Linux
sudo pacman -S bluez dbus ffmpeg clang
```

### Bluetooth Setup

1. Make sure the Bluetooth service is running:
   ```bash
   sudo systemctl start bluetooth
   sudo systemctl enable bluetooth
   ```

2. Make your device discoverable:
   ```bash
   bluetoothctl
   # In bluetoothctl:
   power on
   discoverable on
   pairable on
   ```

## Building

### Basic Build (WAV only)

```bash
cargo build --release
```

### Build with MP3 Support

```bash
cargo build --release --features mp3
```

## Usage

### Basic Usage

Start the recorder with default settings:

```bash
./target/release/bluerec
```

### Advanced Options

```bash
# Specify output directory
./target/release/bluerec --output ~/Music/recordings

# Use a specific Bluetooth adapter
./target/release/bluerec --adapter hci0

# Set custom device name
./target/release/bluerec --name "My Recording Device"

# Enable verbose logging
./target/release/bluerec --verbose
```

### Complete Example

```bash
./target/release/bluerec \
  --output ./recordings \
  --name "Studio Recorder" \
  --compress \
  --verbose
```

## How It Works

BlueRec implements the Bluetooth A2DP (Advanced Audio Distribution Profile) sink role and AVRCP (Audio/Video Remote Control Profile) to:

1. **Register as A2DP Sink**: Advertises itself as a Bluetooth audio receiver via D-Bus to BlueZ
2. **Accept Connections**: When a device connects, negotiates audio codec parameters (SBC)
3. **Receive Audio Stream**: Acquires the media transport and reads SBC-encoded audio data
4. **Decode & Record**: Decodes SBC frames to PCM and writes to WAV files
5. **Capture Metadata**: Listens for AVRCP metadata (track title, artist, album)
6. **Smart Naming**: Uses metadata to create meaningful filenames like "01 - Artist - Song Title.wav"
7. **Optional Compression**: Converts WAV to MP3 after recording completes

### Architecture

```
Bluetooth Device (Phone/Computer)
         |
         | A2DP Stream (SBC encoded)
         v
    BlueZ D-Bus API
         |
         v
   MediaEndpoint Handler
         |
         +---> SetConfiguration
         +---> SelectConfiguration  
         +---> Acquire Transport
         |
         v
   SBC Decoder
         |
         v
   Audio Recorder
         |
         +---> WAV Writer
         +---> [Optional] MP3 Encoder
         |
         v
    Output File: "01 - Artist - Title.mp3"
```

## File Naming

Recordings are automatically named based on AVRCP metadata:

- **With metadata**: `01 - Artist Name - Song Title.wav`
- **Without metadata**: `recording_1234567890.wav` (timestamp-based)

Invalid filename characters are replaced with underscores.

## Troubleshooting

### Permission Issues

If you get D-Bus permission errors, you may need to add a D-Bus policy:

```bash
sudo tee /etc/dbus-1/system.d/bluerec.conf << 'EOF'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <policy user="YOUR_USERNAME">
    <allow send_destination="org.bluez"/>
    <!-- Replies to BlueZ calls go to BlueZ's unique name (":1.xxx") -->
    <allow send_type="method_return"/>
    <allow send_type="error"/>
    <allow send_interface="org.bluez.Media1"/>
    <allow send_interface="org.bluez.MediaEndpoint1"/>
    <allow send_interface="org.bluez.MediaTransport1"/>

    <!-- Allow BlueZ to call into our MediaEndpoint/Agent objects -->
    <allow receive_interface="org.bluez.MediaEndpoint1"/>
    <allow receive_interface="org.bluez.Agent1"/>
  </policy>
</busconfig>
EOF

sudo systemctl reload dbus
```

### Bluetooth Not Discoverable

Make sure your device is discoverable:

```bash
bluetoothctl
power on
discoverable on
pairable on
agent on
default-agent
```

### No Audio Received

1. Check that BlueZ is running: `systemctl status bluetooth`
2. Verify the device is connected: `bluetoothctl devices`
3. Check logs with `--verbose` flag
4. Ensure no other audio application (PulseAudio, PipeWire) is claiming the A2DP endpoint

## Implementation Notes

### SBC Decoding

The application uses **FFmpeg's libavcodec** for SBC decoding. This provides high-quality, well-tested SBC decoding with support for various sample formats and channel configurations.

**Requirements:**
- FFmpeg must be installed with SBC codec support
- Most standard FFmpeg builds include SBC support
- The decoder automatically handles sample format conversion to 16-bit PCM

To verify FFmpeg has SBC support:
```bash
ffmpeg -codecs | grep sbc
```

You should see output like:
```
DEAIL. sbc                  SBC (low-complexity subband codec)
```

### D-Bus Interface

The application uses the `dbus` and `dbus-tokio` crates to communicate with BlueZ via D-Bus. Key interfaces:

- `org.bluez.Media1`: Register the media endpoint
- `org.bluez.MediaEndpoint1`: Implement endpoint callbacks
- `org.bluez.MediaTransport1`: Acquire/release audio transport
- `org.freedesktop.DBus.Properties`: Monitor AVRCP metadata

### AVRCP Metadata

AVRCP metadata is received through D-Bus property change signals. The implementation monitors the media player interface for track changes and updates the metadata accordingly.

## Resources

- [BlueZ A2DP Documentation](https://github.com/bluez/bluez/blob/master/doc/org.bluez.MediaEndpoint.rst)
- [A2DP HOWTO by James B](https://www.lightofdawn.org/wiki/wiki.cgi/BluezA2DP)
- [A2DP Specification](https://www.bluetooth.com/specifications/specs/a2dp-1-4/)
- [AVRCP Specification](https://www.bluetooth.com/specifications/specs/avrcp-1-6-2/)

## License

This project is licensed under the GNU GPL Version 3 or later.

## Contributing

Contributions are welcome! Please feel free to submit pull requests or open issues for bugs and feature requests.

## Roadmap

- [ ] Full SBC decoder integration
- [ ] Support for additional codecs (AAC, aptX)
- [ ] Real-time audio monitoring
- [ ] Album art extraction from AVRCP
- [ ] PulseAudio/PipeWire integration
- [ ] GUI interface
- [ ] Automatic track splitting based on metadata changes
