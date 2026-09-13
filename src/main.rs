use anyhow::{Context, Result};
use clap::Parser;
use dbus::arg::{PropMap, RefArg};
use dbus::channel::MatchingReceiver;
use dbus::message::{MatchRule, Message};
use dbus::nonblock::stdintf::org_freedesktop_dbus::Properties;
use dbus::nonblock::SyncConnection;
use dbus::Path;
use dbus_tokio::connection;
use log::{debug, error, info, warn};
use std::collections::HashMap;
use std::fs;
use std::os::unix::io::FromRawFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::time;

mod a2dp;
mod agent;
mod avrcp;
mod codec;
mod media_endpoint;
mod recorder;

use agent::BluetoothAgent;
use media_endpoint::MediaEndpointHandler;
use recorder::AudioRecorder;

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum PreferredSampleRate {
    #[value(name = "16000")]
    Hz16000,
    #[value(name = "32000")]
    Hz32000,
    #[value(name = "44100")]
    Hz44100,
    #[value(name = "48000")]
    Hz48000,
}

impl PreferredSampleRate {
    fn hz(self) -> u32 {
        match self {
            PreferredSampleRate::Hz16000 => 16_000,
            PreferredSampleRate::Hz32000 => 32_000,
            PreferredSampleRate::Hz44100 => 44_100,
            PreferredSampleRate::Hz48000 => 48_000,
        }
    }
}

/// A2DP Bluetooth headset emulator for recording audio streams
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// Output directory for recorded audio files
    #[arg(short, long, default_value = "./recordings")]
    output: PathBuf,

    /// Bluetooth device name to advertise
    #[arg(short, long, default_value = "BlueRec A2DP Sink")]
    name: String,

    /// Enable verbose debug logging
    #[arg(short, long)]
    verbose: bool,

    /// Bluetooth adapter to use (e.g., hci0)
    #[arg(short, long, default_value = "hci0")]
    adapter: String,

    /// Preferred sampling rate (Hz) to request from the source during codec negotiation
    #[arg(long, value_enum)]
    preferred_sample_rate: Option<PreferredSampleRate>,

    /// Starting song counter (first recording will use this number)
    #[arg(long, default_value_t = 1)]
    counter: u32,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    // Initialize logger
    let log_level = if args.verbose { "debug" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(log_level))
        .init();

    info!("BlueRec A2DP Bluetooth Audio Recorder starting...");
    info!("Output directory: {}", args.output.display());

    // Create output directory if it doesn't exist
    fs::create_dir_all(&args.output)
        .context("Failed to create output directory")?;

    // Connect to D-Bus system bus
    let (resource, conn) = connection::new_system_sync()?;
    
    // Spawn D-Bus resource handler
    tokio::spawn(async {
        let err = resource.await;
        panic!("Lost connection to D-Bus: {}", err);
    });

    // Create shared state for metadata and recording
    let metadata = Arc::new(Mutex::new(avrcp::TrackMetadata::default()));
    let recorder = Arc::new(Mutex::new(AudioRecorder::new(args.output.clone())));

    // Apply starting counter
    if let Ok(mut rec_guard) = recorder.lock() {
        rec_guard.set_starting_counter(args.counter);
        info!("Recording counter starts at {}", args.counter);
    } else {
        error!("Failed to lock AudioRecorder to set starting counter");
    }

    // Create and register MediaEndpoints for A2DP Sink (SBC + aptX HD)
    let endpoint_path = Path::from(format!("/org/bluez/{}/endpoint/a2dp_sink", args.adapter));
    let handler = Arc::new(MediaEndpointHandler::new(
        conn.clone(),
        endpoint_path.clone(),
        metadata.clone(),
        recorder.clone(),
        args.preferred_sample_rate.map(|r| r.hz()),
    ));

    // Register the MediaEndpoint with BlueZ
    handler.register_endpoint(&args.adapter).await?;

    info!("A2DP MediaEndpoint registered successfully");
    
    // Create Bluetooth agent for pairing (but don't register yet)
    let agent = Arc::new(BluetoothAgent::new(conn.clone())?);
    
    // Set up message handler for incoming D-Bus method calls FIRST
    // This must be done before registering the agent so BlueZ can call it
    let cr = handler.get_crossroads();
    let agent_cr = agent.get_crossroads();
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |msg, conn| {
            // Route message based on path
            let path = msg.path().map(|p| p.to_string());
            let interface = msg.interface().map(|i| i.to_string());
            let member = msg.member().map(|m| m.to_string());
            
            debug!("Received D-Bus message: path={:?}, interface={:?}, member={:?}", 
                   path, interface, member);
            
            if let Some(ref p) = path {
                if p.starts_with("/org/bluez/bluerec/agent") {
                    // Agent message
                    debug!("Routing to agent handler");
                    if let Ok(mut agent_guard) = agent_cr.lock() {
                        let _ = agent_guard.handle_message(msg, conn);
                    } else {
                        error!("Failed to lock agent crossroads");
                    }
                } else {
                    // MediaEndpoint message
                    debug!("Routing to media endpoint handler");
                    if let Ok(mut cr_guard) = cr.lock() {
                        let _ = cr_guard.handle_message(msg, conn);
                    } else {
                        error!("Failed to lock MediaEndpoint crossroads");
                    }
                }
            } else {
                warn!("Received message with no path");
            }
            true
        }),
    );

    info!("D-Bus message handler registered");
    
    // Now register the agent with BlueZ (after message handler is ready)
    agent.register().await?;
    
    // Configure Bluetooth adapter
    configure_bluetooth_adapter(&conn, &args.adapter, &args.name).await?;
    
    // Monitor for transport property changes
    let handler_clone = handler.clone();
    let metadata_clone = metadata.clone();
    let recorder_clone = recorder.clone();
    let conn_clone = conn.clone();
    
    tokio::spawn(async move {
        if let Err(e) = monitor_transport_state(
            handler_clone,
            metadata_clone,
            recorder_clone,
            conn_clone,
        )
        .await
        {
            error!("Transport monitoring error: {}", e);
        }
    });
    
    // Monitor for AVRCP metadata changes
    let metadata_clone2 = metadata.clone();
    let recorder_clone2 = recorder.clone();
    let conn_clone2 = conn.clone();
    
    tokio::spawn(async move {
        if let Err(e) = monitor_avrcp_metadata(metadata_clone2, recorder_clone2, conn_clone2).await {
            error!("AVRCP monitoring error: {}", e);
        }
    });

    info!("Waiting for Bluetooth connections...");

    // Keep the application running
    loop {
        time::sleep(Duration::from_secs(1)).await;
    }
}

/// Monitor MediaTransport1 state changes and handle streaming
async fn monitor_transport_state(
    handler: Arc<MediaEndpointHandler>,
    metadata: Arc<Mutex<avrcp::TrackMetadata>>,
    recorder: Arc<Mutex<AudioRecorder>>,
    conn: Arc<SyncConnection>,
) -> Result<()> {
    info!("Starting transport state monitor");

    // Set up signal match for PropertyChanged on MediaTransport1
    let match_rule = MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
    
    conn.add_match(match_rule)
        .await
        .context("Failed to add D-Bus match rule")?;

    let mut streaming = false;
    let mut last_acquire_attempt: Option<Instant> = None;

    loop {
        time::sleep(Duration::from_millis(500)).await;

        // Check if we have a transport path
        let transport_path = match handler.get_transport_path() {
            Some(path) => path,
            None => {
                if streaming {
                    info!("Transport lost, stopping stream");
                    streaming = false;
                    
                    if let Ok(mut rec) = recorder.lock() {
                        let filename = metadata.lock().ok().map(|m| m.to_filename("recording"));
                        let _ = rec.stop_recording(filename);
                    }
                }
                continue;
            }
        };

        // Get transport state
        let proxy = dbus::nonblock::Proxy::new(
            "org.bluez",
            transport_path.clone(),
            Duration::from_secs(2),
            conn.clone(),
        );

        let state_result: Result<String, _> = proxy
            .get("org.bluez.MediaTransport1", "State")
            .await;

        match state_result {
            Ok(state) => {
                debug!("Transport state: {}", state);

                // BlueZ transitions: idle -> pending -> active.
                // In practice, BlueZ expects the client to call Acquire() while in "pending",
                // and the transport becomes "active" once acquired.
                let should_stream = state == "pending" || state == "active";

                if should_stream && !streaming {
                    // Prevent tight-looping if Acquire fails.
                    if last_acquire_attempt
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
                    {
                        continue;
                    }
                    last_acquire_attempt = Some(Instant::now());

                    info!("Transport state is '{}' - acquiring and starting audio stream", state);

                    match handler.acquire_transport().await {
                        Ok((fd, mtu)) => {
                            info!("Acquired transport: fd={}, mtu={}", fd, mtu);
                            streaming = true;
                            last_acquire_attempt = None;

                            // Start recording with metadata filename
                            // AVRCP metadata often arrives slightly after the stream starts.
                            // Wait briefly for it so the filename is meaningful.
                            for _ in 0..10 {
                                let has_meta = metadata
                                    .lock()
                                    .ok()
                                    .is_some_and(|m| m.title.is_some() || m.artist.is_some());
                                if has_meta {
                                    break;
                                }
                                time::sleep(Duration::from_millis(100)).await;
                            }

                            let filename = metadata
                                .lock()
                                .ok()
                                .map(|m| m.to_filename("recording"));

                            if let Ok(mut rec) = recorder.lock() {
                                if let Err(e) = rec.start_recording(filename) {
                                    error!("Failed to start recording: {}", e);
                                    streaming = false;
                                    continue;
                                }
                            }

                            // Spawn audio streaming task
                            let fd_copy = fd;
                            let codec_kind = handler.current_codec().unwrap_or(crate::a2dp::A2dpCodecKind::Sbc);
                            let recorder_clone = recorder.clone();
                            tokio::spawn(async move {
                                if let Err(e) = stream_audio(fd_copy, codec_kind, recorder_clone).await {
                                    error!("Audio streaming error: {:#}", e);
                                }
                            });
                        }
                        Err(e) => {
                            error!("Failed to acquire transport: {}", e);
                        }
                    }
                } else if !should_stream {
                    last_acquire_attempt = None;

                    if streaming {
                    info!("Transport no longer active - stopping stream");
                    streaming = false;

                    if let Ok(mut rec) = recorder.lock() {
                        let filename = metadata.lock().ok().map(|m| m.to_filename("recording"));
                        if let Err(e) = rec.stop_recording(filename) {
                            error!("Failed to stop recording: {}", e);
                        }
                    }

                    let _ = handler.release_transport().await;
                    }
                }
            }
            Err(e) => {
                debug!("Could not get transport state: {}", e);
            }
        }
    }
}

/// Stream audio data from the transport file descriptor
async fn stream_audio(
    fd: i32,
    codec_kind: crate::a2dp::A2dpCodecKind,
    recorder: Arc<Mutex<AudioRecorder>>,
) -> Result<()> {
    info!("Starting audio streaming from fd {}", fd);

    let (sample_rate, channels) = recorder
        .lock()
        .map(|r| r.audio_config())
        .unwrap_or((44100, 2));

    let mut decoder = codec::AudioDecoder::new(codec_kind, sample_rate, channels)
        .context("Failed to create audio decoder")?;

    // Convert raw fd to tokio async file
    let mut file = unsafe {
        tokio::fs::File::from_raw_fd(fd)
    };

    let mut buffer = vec![0u8; 4096];
    let mut total_bytes = 0;

    fn maybe_extract_a2dp_payload(packet: &[u8], codec_kind: crate::a2dp::A2dpCodecKind) -> &[u8] {
        // BlueZ transports may deliver either RTP packets or raw codec frames.
        if packet.len() < 2 {
            return packet;
        }
        if codec_kind == crate::a2dp::A2dpCodecKind::Sbc && packet[0] == 0x9C {
            // Definitely raw SBC.
            return packet;
        }

        // Quick RTP plausibility check.
        if packet.len() < 14 {
            return packet;
        }
        let v = packet[0] >> 6;
        if v != 2 {
            return packet;
        }

        let has_padding = (packet[0] & 0x20) != 0;
        let has_extension = (packet[0] & 0x10) != 0;
        let csrc_count = (packet[0] & 0x0f) as usize;

        let mut header_len = 12 + (csrc_count * 4);
        if packet.len() <= header_len {
            return packet;
        }

        if has_extension {
            if packet.len() < header_len + 4 {
                return packet;
            }
            let ext_len_words = u16::from_be_bytes([packet[header_len + 2], packet[header_len + 3]]) as usize;
            header_len += 4 + (ext_len_words * 4);
            if packet.len() <= header_len {
                return packet;
            }
        }

        let mut end = packet.len();
        if has_padding {
            let pad_len = *packet.last().unwrap() as usize;
            if pad_len == 0 || pad_len >= end {
                return packet;
            }
            end -= pad_len;
        }

        let payload = &packet[header_len..end];

        match codec_kind {
            crate::a2dp::A2dpCodecKind::Sbc => {
                // For SBC-over-RTP, payload[0] is SBC payload header, and payload[1] should be SBC syncword 0x9C.
                if payload.len() < 2 || payload[1] != 0x9C {
                    return packet;
                }
                &payload[1..]
            }
            crate::a2dp::A2dpCodecKind::AptxHd => {
                // aptX HD uses raw codec frames in RTP payload (no SBC payload header).
                if payload.is_empty() {
                    packet
                } else {
                    payload
                }
            }
        }
    }

    loop {
        match file.read(&mut buffer).await {
            Ok(0) => {
                info!("End of stream reached (total {} bytes)", total_bytes);
                break;
            }
            Ok(n) => {
                total_bytes += n;
                debug!("Read {} bytes from transport", n);

                // Decode SBC data
                let packet = &buffer[..n];
                let payload = maybe_extract_a2dp_payload(packet, codec_kind);

                match decoder.decode(payload) {
                    Ok(pcm) => {
                        let sample_count = match &pcm {
                            crate::codec::PcmSamples::I16(v) => v.len(),
                            crate::codec::PcmSamples::I32(v) => v.len(),
                        };
                        debug!("Decoded {} samples", sample_count);

                        if let Ok(mut rec) = recorder.lock() {
                            let write_result = match pcm {
                                crate::codec::PcmSamples::I16(samples) => {
                                    rec.write_samples_i16(&samples)
                                }
                                crate::codec::PcmSamples::I32(samples) => {
                                    rec.write_samples_i32(&samples)
                                }
                            };
                            if let Err(e) = write_result {
                                error!("Failed to write samples: {}", e);
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Decode error: {}", e);
                        // Continue on decode errors - might be partial frames
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // The transport fd is often non-blocking; wait a moment and retry.
                time::sleep(Duration::from_millis(10)).await;
                continue;
            }
            Err(e) => {
                error!("Read error from transport: {}", e);
                break;
            }
        }
    }

    // Flush any remaining samples
    match decoder.flush() {
        Ok(pcm) if !pcm.is_empty() => {
            let sample_count = match &pcm {
                crate::codec::PcmSamples::I16(v) => v.len(),
                crate::codec::PcmSamples::I32(v) => v.len(),
            };
            info!("Flushed {} remaining samples", sample_count);
            if let Ok(mut rec) = recorder.lock() {
                let _ = match pcm {
                    crate::codec::PcmSamples::I16(samples) => rec.write_samples_i16(&samples),
                    crate::codec::PcmSamples::I32(samples) => rec.write_samples_i32(&samples),
                };
            }
        }
        _ => {}
    }

    info!("Audio streaming stopped");
    Ok(())
}

/// Monitor AVRCP metadata changes from MediaPlayer1
async fn monitor_avrcp_metadata(
    metadata: Arc<Mutex<avrcp::TrackMetadata>>,
    recorder: Arc<Mutex<AudioRecorder>>,
    conn: Arc<SyncConnection>,
) -> Result<()> {
    info!("Starting AVRCP metadata monitor");

    // PropertiesChanged is emitted on org.freedesktop.DBus.Properties.
    // The first argument (interface_name) tells us which interface changed.
    // BlueZ's AVRCP metadata lives under org.bluez.MediaPlayer1.
    let match_rule = MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
    
    let _match_token = conn.add_match(match_rule.clone())
        .await
        .context("Failed to add AVRCP match rule")?;

    // Set up message stream
    let (msg_tx, mut msg_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
    
    conn.start_receive(
        match_rule,
        Box::new(move |msg: Message, _conn| {
            // Forward without parsing here (Message isn't Clone in this dbus crate version).
            // We'll parse and filter in the processing loop.
            let _ = msg_tx.send(msg);
            true
        }),
    );

    info!("AVRCP metadata monitoring active");

    // Some system D-Bus policies allow method calls to org.bluez but restrict
    // delivery of org.bluez signals to unprivileged clients.
    // Polling GetManagedObjects gives us a reliable fallback.
    let mut poll = time::interval(Duration::from_secs(2));
    poll.set_missed_tick_behavior(time::MissedTickBehavior::Skip);

    fn should_split_recording(old: &avrcp::TrackMetadata, new: &avrcp::TrackMetadata) -> bool {
        // Avoid splitting on initial metadata population (None -> Some).
        if let (Some(old_title), Some(new_title)) = (&old.title, &new.title) {
            if old_title != new_title {
                return true;
            }
        }

        // Fallback: if title isn't available at all, split on track number changes.
        if old.title.is_none() && new.title.is_none() {
            if let (Some(old_num), Some(new_num)) = (old.track_number, new.track_number) {
                if old_num != new_num {
                    return true;
                }
            }
        }

        false
    }

    fn maybe_split(
        recorder: &Arc<Mutex<AudioRecorder>>,
        old: avrcp::TrackMetadata,
        new: avrcp::TrackMetadata,
    ) {
        if !should_split_recording(&old, &new) {
            return;
        }

        let Ok(mut rec) = recorder.lock() else {
            return;
        };
        if !rec.is_recording() {
            return;
        }

        let prev_name = Some(old.to_filename("recording"));
        let new_name = Some(new.to_filename("recording"));
        info!("Track changed; splitting recording: {:?} -> {:?}", prev_name, new_name);

        if let Err(e) = rec.stop_recording(prev_name) {
            error!("Failed to stop recording on track change: {}", e);
            return;
        }
        if let Err(e) = rec.start_recording(new_name) {
            error!("Failed to start new recording on track change: {}", e);
        }
    }

    // Process incoming signals
    loop {
        tokio::select! {
            _ = poll.tick() => {
                match poll_avrcp_metadata(&metadata, &conn).await {
                    Ok(Some((old, new))) => maybe_split(&recorder, old, new),
                    Ok(None) => {}
                    Err(e) => debug!("AVRCP polling failed: {:#}", e),
                }
            }
            msg = msg_rx.recv() => {
                let Some(msg) = msg else { break; };
                debug!("Received AVRCP property change signal");

                // Parse PropertiesChanged signal
                // Format: PropertiesChanged(interface_name, changed_properties, invalidated_properties)
                let read_result: Result<(
                    String,
                    HashMap<String, dbus::arg::Variant<Box<dyn RefArg>>>,
                    Vec<String>,
                ), _> = msg.read3();

                if let Ok((iface_name, changed_props, _)) = read_result {
                    if iface_name != "org.bluez.MediaPlayer1" && iface_name != "org.bluez.MediaItem1" {
                        continue;
                    }
                    debug!("Changed properties: {:?}", changed_props.keys());

                    // Snapshot before applying updates so we can detect track transitions.
                    let old_meta = metadata.lock().ok().map(|m| m.clone());

                    // Look for Track property which contains metadata
                    if let Some(track_variant) = changed_props.get("Track") {
                        if let Some(track_map) = parse_track_variant(track_variant) {
                            if !track_map.is_empty() {
                                info!("Received AVRCP track metadata");
                                if let Ok(mut meta) = metadata.lock() {
                                    meta.update_from_dbus(&track_map);
                                }
                            }
                        }
                    }

                    // Also check for direct property updates (some implementations may use this)
                    if changed_props.contains_key("Title")
                        || changed_props.contains_key("Artist")
                        || changed_props.contains_key("Album")
                    {
                        info!("Received AVRCP metadata update (iface={})", iface_name);
                        if let Ok(mut meta) = metadata.lock() {
                            meta.update_from_dbus(&changed_props);
                        }
                    }

                    if let Some(old) = old_meta {
                        if let Ok(meta) = metadata.lock() {
                            let new = meta.clone();
                            drop(meta);
                            maybe_split(&recorder, old, new);
                        }
                    }
                }
            }
        }
    }

    Ok(())
}

fn parse_track_variant(
    track_variant: &dbus::arg::Variant<Box<dyn RefArg>>,
) -> Option<HashMap<String, dbus::arg::Variant<Box<dyn RefArg>>>> {
    // Track is a{sv}.
    // Unfortunately, depending on where it came from (signal vs GetManagedObjects),
    // RefArg iteration can present as either:
    //   - iterator of dict-entry values, each with (key, value)
    //   - flat iterator alternating key, value
    let iter = track_variant.0.as_iter()?;
    let items: Vec<Box<dyn RefArg>> = iter.map(|v| v.box_clone()).collect();

    // Strategy 1: dict-entry objects
    let mut track_map: HashMap<String, dbus::arg::Variant<Box<dyn RefArg>>> = HashMap::new();
    for entry in &items {
        let Some(mut entry_iter) = entry.as_iter() else {
            continue;
        };
        let key = entry_iter.next().and_then(|v| v.as_str());
        let value = entry_iter.next();
        if let (Some(key), Some(value)) = (key, value) {
            track_map.insert(key.to_string(), dbus::arg::Variant(value.box_clone()));
        }
    }
    if !track_map.is_empty() {
        return Some(track_map);
    }

    // Strategy 2: alternating key/value
    let mut track_map: HashMap<String, dbus::arg::Variant<Box<dyn RefArg>>> = HashMap::new();
    let mut i = 0usize;
    while i + 1 < items.len() {
        if let Some(key) = items[i].as_str() {
            track_map.insert(key.to_string(), dbus::arg::Variant(items[i + 1].box_clone()));
        }
        i += 2;
    }
    Some(track_map)
}

async fn poll_avrcp_metadata(
    metadata: &Arc<Mutex<avrcp::TrackMetadata>>,
    conn: &Arc<SyncConnection>,
) -> Result<Option<(avrcp::TrackMetadata, avrcp::TrackMetadata)>> {
    let old = metadata.lock().ok().map(|m| m.clone());
    // BlueZ exposes all objects via ObjectManager, but distros differ on which
    // path exports the interface. Most commonly it's on '/'.
    async fn get_managed_objects(
        conn: &Arc<SyncConnection>,
        path: &str,
    ) -> std::result::Result<HashMap<Path<'static>, HashMap<String, PropMap>>, dbus::Error> {
        let proxy = dbus::nonblock::Proxy::new(
            "org.bluez",
            path,
            Duration::from_secs(2),
            conn.clone(),
        );
        let (managed,): (HashMap<Path<'static>, HashMap<String, PropMap>>,) = proxy
            .method_call("org.freedesktop.DBus.ObjectManager", "GetManagedObjects", ())
            .await?;
        Ok(managed)
    }

    let managed = match get_managed_objects(conn, "/").await {
        Ok(m) => m,
        Err(e) => {
            // If '/' isn't available, try the historical '/org/bluez' path.
            if e.name() == Some("org.freedesktop.DBus.Error.UnknownMethod") {
                get_managed_objects(conn, "/org/bluez").await.map_err(|e2| {
                    let name = e2.name().unwrap_or("<unknown>");
                    anyhow::anyhow!("GetManagedObjects D-Bus error {}: {}", name, e2)
                })?
            } else {
                let name = e.name().unwrap_or("<unknown>");
                return Err(anyhow::anyhow!("GetManagedObjects D-Bus error {}: {}", name, e));
            }
        }
    };

    for (_path, ifaces) in managed {
        if let Some(props) = ifaces.get("org.bluez.MediaPlayer1") {
            if let Some(track_variant) = props.get("Track") {
                if let Some(track_map) = parse_track_variant(track_variant) {
                    if !track_map.is_empty() {
                        if let Ok(mut meta) = metadata.lock() {
                            meta.update_from_dbus(&track_map);
                        }
                    }
                }
            }
        }

        if let Some(props) = ifaces.get("org.bluez.MediaItem1") {
            // MediaItem1 can carry Title/Artist directly on some devices.
            if props.contains_key("Title") || props.contains_key("Artist") || props.contains_key("Album") {
                if let Ok(mut meta) = metadata.lock() {
                    meta.update_from_dbus(props);
                }
            }
        }
    }

    let (Some(old), Ok(meta)) = (old, metadata.lock()) else {
        return Ok(None);
    };
    let new = meta.clone();
    drop(meta);

    // Only report a change when we'd actually split.
    let changed = {
        if let (Some(old_title), Some(new_title)) = (&old.title, &new.title) {
            old_title != new_title
        } else if old.title.is_none() && new.title.is_none() {
            matches!((old.track_number, new.track_number), (Some(o), Some(n)) if o != n)
        } else {
            false
        }
    };

    Ok(if changed { Some((old, new)) } else { None })
}

/// Configure the Bluetooth adapter to be discoverable and pairable with the specified name
async fn configure_bluetooth_adapter(
    conn: &Arc<SyncConnection>,
    adapter: &str,
    name: &str,
) -> Result<()> {
    info!("Configuring Bluetooth adapter {}", adapter);
    
    let adapter_path = format!("/org/bluez/{}", adapter);
    let proxy = dbus::nonblock::Proxy::new(
        "org.bluez",
        adapter_path,
        Duration::from_secs(5),
        conn.clone(),
    );
    
    // Set the alias (display name)
    info!("Setting Bluetooth name to: {}", name);
    proxy.set("org.bluez.Adapter1", "Alias", name)
        .await
        .context("Failed to set Bluetooth adapter name")?;
    
    // Make discoverable
    info!("Making Bluetooth adapter discoverable");
    proxy.set("org.bluez.Adapter1", "Discoverable", true)
        .await
        .context("Failed to make adapter discoverable")?;
    
    // Make pairable
    info!("Making Bluetooth adapter pairable");
    proxy.set("org.bluez.Adapter1", "Pairable", true)
        .await
        .context("Failed to make adapter pairable")?;
    
    // Set discoverable timeout to 0 (always discoverable)
    proxy.set("org.bluez.Adapter1", "DiscoverableTimeout", 0u32)
        .await
        .context("Failed to set discoverable timeout")?;
    
    // Set pairable timeout to 0 (always pairable)
    proxy.set("org.bluez.Adapter1", "PairableTimeout", 0u32)
        .await
        .context("Failed to set pairable timeout")?;
    
    info!("Bluetooth adapter configured successfully");
    info!("Device '{}' is now visible and pairable", name);
    
    Ok(())
}

