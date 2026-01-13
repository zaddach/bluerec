/// MediaEndpoint D-Bus interface implementation for A2DP
use anyhow::{Context, Result};
use dbus::arg::{RefArg, Variant};
use dbus::Path;
use dbus_crossroads::{Crossroads, IfaceBuilder};
use log::{debug, error, info, warn};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::a2dp::{
    A2dpCodecKind, SbcConfiguration, A2DP_CODEC_SBC, A2DP_CODEC_VENDOR, A2DP_CODEC_ID_APTX_HD,
    A2DP_VENDOR_ID_APTX_HD, APTX_CHANNEL_MODE_MONO, APTX_CHANNEL_MODE_STEREO,
    APTX_SAMPLING_FREQ_44100, APTX_SAMPLING_FREQ_48000,
};
use crate::avrcp::TrackMetadata;
use crate::recorder::AudioRecorder;

const BLUEZ_SERVICE: &str = "org.bluez";
const MEDIA_INTERFACE: &str = "org.bluez.Media1";
const MEDIA_ENDPOINT_INTERFACE: &str = "org.bluez.MediaEndpoint1";
const MEDIA_TRANSPORT_INTERFACE: &str = "org.bluez.MediaTransport1";

// A2DP UUIDs
const A2DP_SINK_UUID: &str = "0000110B-0000-1000-8000-00805F9B34FB";

#[derive(Debug, Default)]
struct EndpointShared {
    transport_path: Option<Path<'static>>,
    codec: Option<A2dpCodecKind>,
    sbc_config: Option<SbcConfiguration>,
    raw_configuration: Vec<u8>,
    preferred_sample_rate: Option<u32>,
}

#[derive(Clone)]
struct EndpointObjectData {
    codec: A2dpCodecKind,
    shared: Arc<Mutex<EndpointShared>>,
    metadata: Arc<Mutex<TrackMetadata>>,
    recorder: Arc<Mutex<AudioRecorder>>,
}

pub struct MediaEndpointHandler {
    conn: Arc<dbus::nonblock::SyncConnection>,
    sbc_endpoint_path: Path<'static>,
    aptx_hd_endpoint_path: Path<'static>,
    crossroads: Arc<Mutex<Crossroads>>,
    shared: Arc<Mutex<EndpointShared>>,
}

impl MediaEndpointHandler {
    pub fn new(
        conn: Arc<dbus::nonblock::SyncConnection>,
        endpoint_path: Path<'static>,
        metadata: Arc<Mutex<TrackMetadata>>,
        recorder: Arc<Mutex<AudioRecorder>>,
        preferred_sample_rate: Option<u32>,
    ) -> Self {
        let sbc_endpoint_path = endpoint_path;
        let aptx_hd_endpoint_path = Path::from(format!("{}_aptx_hd", sbc_endpoint_path));

        let shared: Arc<Mutex<EndpointShared>> = Arc::new(Mutex::new(EndpointShared {
            preferred_sample_rate,
            ..EndpointShared::default()
        }));

        let sbc_data = EndpointObjectData {
            codec: A2dpCodecKind::Sbc,
            shared: shared.clone(),
            metadata: metadata.clone(),
            recorder: recorder.clone(),
        };

        let aptx_hd_data = EndpointObjectData {
            codec: A2dpCodecKind::AptxHd,
            shared: shared.clone(),
            metadata,
            recorder,
        };

        let mut crossroads = Crossroads::new();
        
        // Register the MediaEndpoint1 interface
        let iface_token = crossroads.register(MEDIA_ENDPOINT_INTERFACE, |b: &mut IfaceBuilder<EndpointObjectData>| {
            // SetConfiguration method
            b.method(
                "SetConfiguration",
                ("transport", "properties"),
                (),
                |_ctx, data, (transport, properties): (Path, HashMap<String, Variant<Box<dyn RefArg>>>)| {
                    info!("SetConfiguration called (codec={}) for transport: {}", data.codec.name(), transport);

                    // Store transport path + current codec
                    if let Ok(mut shared) = data.shared.lock() {
                        shared.transport_path = Some(transport.into_static());
                        shared.codec = Some(data.codec);
                        shared.raw_configuration.clear();
                    }
                    
                    // Extract and parse SBC configuration.
                    // BlueZ sends the selected codec configuration under the "Configuration" key.
                    if let Some(config_variant) = properties.get("Configuration") {
                        if let Some(cfg_iter) = config_variant.0.as_iter() {
                            let cfg_vec: Vec<u8> = cfg_iter
                                .filter_map(|v| v.as_u64().map(|u| u as u8))
                                .collect();

                            debug!("Received configuration: {:?}", cfg_vec);

                            if let Ok(mut shared) = data.shared.lock() {
                                shared.raw_configuration = cfg_vec.clone();
                            }

                            match data.codec {
                                A2dpCodecKind::Sbc => match SbcConfiguration::from_capabilities(&cfg_vec) {
                                    Ok(config) => {
                                        info!("Configured SBC: {:?}", config);

                                        if let Ok(mut shared) = data.shared.lock() {
                                            shared.sbc_config = Some(config.clone());
                                        }

                                        if let Ok(mut recorder) = data.recorder.lock() {
                                            recorder.set_audio_config(config.sampling_frequency, config.channels());
                                            recorder.set_sample_bits(16);
                                        }
                                    }
                                    Err(e) => warn!("Failed to parse SBC configuration: {}", e),
                                },
                                A2dpCodecKind::AptxHd => {
                                    // aptX HD config layout follows the upstream `a2dp_aptx_hd_t`:
                                    // 4 bytes vendor_id LE, 2 bytes codec_id LE, 1 byte (freq/channel), 4 reserved.
                                    // The selected config should have *one* frequency bit and one channel_mode bit set.
                                    let (mut sample_rate, mut channels) = (48_000u32, 2u16);

                                    if cfg_vec.len() >= 7 {
                                        let vendor_id = u32::from_le_bytes([cfg_vec[0], cfg_vec[1], cfg_vec[2], cfg_vec[3]]);
                                        let codec_id = u16::from_le_bytes([cfg_vec[4], cfg_vec[5]]);

                                        if vendor_id == A2DP_VENDOR_ID_APTX_HD && codec_id == A2DP_CODEC_ID_APTX_HD {
                                            let b = cfg_vec[6];
                                            let freq = (b >> 4) & 0x0F;
                                            let ch = b & 0x0F;

                                            sample_rate = if freq & APTX_SAMPLING_FREQ_48000 != 0 {
                                                48_000
                                            } else if freq & APTX_SAMPLING_FREQ_44100 != 0 {
                                                44_100
                                            } else {
                                                48_000
                                            };

                                            channels = if ch & APTX_CHANNEL_MODE_STEREO != 0 {
                                                2
                                            } else if ch & APTX_CHANNEL_MODE_MONO != 0 {
                                                1
                                            } else {
                                                2
                                            };
                                        } else {
                                            warn!(
                                                "aptX HD SetConfiguration had unexpected vendor/codec: vendor_id=0x{vendor_id:08x} codec_id=0x{codec_id:04x}"
                                            );
                                        }
                                    } else {
                                        warn!("aptX HD SetConfiguration too short: {} bytes", cfg_vec.len());
                                    }

                                    if let Ok(mut recorder) = data.recorder.lock() {
                                        recorder.set_audio_config(sample_rate, channels);
                                        recorder.set_sample_bits(32);
                                    }
                                }
                            }
                        }
                    } else {
                        debug!("SetConfiguration properties missing 'Configuration' key (keys: {:?})", properties.keys());
                    }
                    
                    Ok(())
                },
            );
            
            // SelectConfiguration method
            b.method(
                "SelectConfiguration",
                ("capabilities",),
                ("configuration",),
                |_ctx, data, (capabilities,): (Vec<u8>,)| {
                    info!("SelectConfiguration called (codec={})", data.codec.name());
                    debug!("Remote capabilities: {:?}", capabilities);

                    let preferred_sample_rate = data
                        .shared
                        .lock()
                        .ok()
                        .and_then(|s| s.preferred_sample_rate);

                    match data.codec {
                        A2dpCodecKind::Sbc => {
                            if capabilities.len() < 4 {
                                return Err(dbus::MethodErr::failed(&format!(
                                    "Invalid SBC capabilities length: {}",
                                    capabilities.len()
                                )));
                            }

                            let config = SbcConfiguration::from_capabilities_with_preferred(
                                &capabilities,
                                preferred_sample_rate,
                            )
                                .map_err(|e| {
                                    error!("Failed to parse SBC capabilities: {}", e);
                                    dbus::MethodErr::failed(&format!("Invalid capabilities: {}", e))
                                })?;

                            info!("Selected SBC configuration: {:?}", config);
                            Ok((config.to_capabilities(),))
                        }
                        A2dpCodecKind::AptxHd => {
                            // aptX HD caps/config: vendor_id (4) + codec_id (2) + freq/ch byte (1) + 4 reserved.
                            if capabilities.len() < 7 {
                                return Err(dbus::MethodErr::failed(&format!(
                                    "Invalid aptX HD capabilities length: {}",
                                    capabilities.len()
                                )));
                            }

                            let vendor_id = u32::from_le_bytes([
                                capabilities[0],
                                capabilities[1],
                                capabilities[2],
                                capabilities[3],
                            ]);
                            let codec_id = u16::from_le_bytes([capabilities[4], capabilities[5]]);
                            if vendor_id != A2DP_VENDOR_ID_APTX_HD || codec_id != A2DP_CODEC_ID_APTX_HD {
                                return Err(dbus::MethodErr::failed(&format!(
                                    "Unexpected aptX HD vendor/codec: vendor_id=0x{vendor_id:08x} codec_id=0x{codec_id:04x}"
                                )));
                            }

                            let b = capabilities[6];
                            let freq_mask = (b >> 4) & 0x0F;
                            let ch_mask = b & 0x0F;

                            let preferred_freq_bit = match preferred_sample_rate {
                                Some(48_000) => Some(APTX_SAMPLING_FREQ_48000),
                                Some(44_100) => Some(APTX_SAMPLING_FREQ_44100),
                                _ => None,
                            };

                            // Prefer requested sample rate when possible, else keep existing 48k->44.1k preference.
                            let chosen_freq = if let Some(bit) = preferred_freq_bit {
                                if freq_mask & bit != 0 {
                                    bit
                                } else if freq_mask & APTX_SAMPLING_FREQ_48000 != 0 {
                                    APTX_SAMPLING_FREQ_48000
                                } else if freq_mask & APTX_SAMPLING_FREQ_44100 != 0 {
                                    APTX_SAMPLING_FREQ_44100
                                } else {
                                    return Err(dbus::MethodErr::failed(
                                        "No supported aptX HD sampling frequency",
                                    ));
                                }
                            } else if freq_mask & APTX_SAMPLING_FREQ_48000 != 0 {
                                APTX_SAMPLING_FREQ_48000
                            } else if freq_mask & APTX_SAMPLING_FREQ_44100 != 0 {
                                APTX_SAMPLING_FREQ_44100
                            } else {
                                return Err(dbus::MethodErr::failed(
                                    "No supported aptX HD sampling frequency",
                                ));
                            };

                            let chosen_ch = if ch_mask & APTX_CHANNEL_MODE_STEREO != 0 {
                                APTX_CHANNEL_MODE_STEREO
                            } else if ch_mask & APTX_CHANNEL_MODE_MONO != 0 {
                                APTX_CHANNEL_MODE_MONO
                            } else {
                                return Err(dbus::MethodErr::failed("No supported aptX HD channel mode"));
                            };

                            let mut config = Vec::with_capacity(11);
                            config.extend_from_slice(&A2DP_VENDOR_ID_APTX_HD.to_le_bytes());
                            config.extend_from_slice(&A2DP_CODEC_ID_APTX_HD.to_le_bytes());
                            config.push((chosen_freq << 4) | (chosen_ch & 0x0F));
                            config.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);

                            Ok((config,))
                        }
                    }
                },
            );
            
            // ClearConfiguration method
            b.method(
                "ClearConfiguration",
                ("transport",),
                (),
                |_ctx, data, (transport,): (Path,)| {
                    info!("ClearConfiguration called for transport: {}", transport);

                    // Clear shared configuration
                    if let Ok(mut shared) = data.shared.lock() {
                        shared.transport_path = None;
                        shared.codec = None;
                        shared.sbc_config = None;
                        shared.raw_configuration.clear();
                    }
                    
                    // Stop recording
                    if let Ok(mut recorder) = data.recorder.lock() {
                        let filename = data.metadata.lock().ok().map(|m| m.to_filename("recording"));
                        if let Err(e) = recorder.stop_recording(filename) {
                            error!("Failed to stop recording: {}", e);
                        }
                    }
                    
                    // Clear metadata
                    if let Ok(mut metadata) = data.metadata.lock() {
                        metadata.clear();
                    }
                    
                    Ok(())
                },
            );
            
            // Release method
            b.method(
                "Release",
                (),
                (),
                |_ctx, data, ()| {
                    info!("Release called - endpoint is being unregistered");
                    
                    // Clean up resources
                    if let Ok(mut recorder) = data.recorder.lock() {
                        let filename = data.metadata.lock().ok().map(|m| m.to_filename("recording"));
                        if let Err(e) = recorder.stop_recording(filename) {
                            error!("Failed to stop recording during release: {}", e);
                        }
                    }
                    
                    Ok(())
                },
            );
        });
        
        // Insert both endpoint objects
        crossroads.insert(sbc_endpoint_path.clone(), &[iface_token], sbc_data);
        crossroads.insert(aptx_hd_endpoint_path.clone(), &[iface_token], aptx_hd_data);

        Self {
            conn,
            sbc_endpoint_path,
            aptx_hd_endpoint_path,
            crossroads: Arc::new(Mutex::new(crossroads)),
            shared,
        }
    }
    
    /// Get the crossroads instance for message handling
    pub fn get_crossroads(&self) -> Arc<Mutex<Crossroads>> {
        self.crossroads.clone()
    }
    
    /// Get the transport path if available
    pub fn get_transport_path(&self) -> Option<Path<'static>> {
        self.shared.lock().ok().and_then(|s| s.transport_path.clone())
    }

    pub fn current_codec(&self) -> Option<A2dpCodecKind> {
        self.shared.lock().ok().and_then(|s| s.codec)
    }

    /// Register the MediaEndpoint with BlueZ Media interface
    pub async fn register_endpoint(&self, adapter: &str) -> Result<()> {
        let media_path = format!("/org/bluez/{}", adapter);

        let preferred_sample_rate = self
            .shared
            .lock()
            .ok()
            .and_then(|s| s.preferred_sample_rate);
        
        info!("Registering A2DP Sink endpoint at {}", self.sbc_endpoint_path);

        // Call RegisterEndpoint on org.bluez.Media1
        let proxy = dbus::nonblock::Proxy::new(
            BLUEZ_SERVICE,
            media_path,
            Duration::from_secs(5),
            self.conn.clone(),
        );

        // SBC endpoint
        {
            let mut properties: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
            properties.insert(
                "UUID".to_string(),
                Variant(Box::new(A2DP_SINK_UUID.to_string())),
            );
            properties.insert("Codec".to_string(), Variant(Box::new(A2DP_CODEC_SBC)));
            properties.insert(
                "Capabilities".to_string(),
                Variant(Box::new(SbcConfiguration::default_sink_capabilities())),
            );

            if preferred_sample_rate.is_some() {
                properties.insert(
                    "Capabilities".to_string(),
                    Variant(Box::new(SbcConfiguration::default_sink_capabilities_with_preferred(
                        preferred_sample_rate,
                    ))),
                );
            }

            proxy
                .method_call::<(), _, _, _>(
                    MEDIA_INTERFACE,
                    "RegisterEndpoint",
                    (self.sbc_endpoint_path.clone(), properties),
                )
                .await
                .context("Failed to register SBC MediaEndpoint with BlueZ")?;
        }

        // aptX HD endpoint
        {
            info!("Registering A2DP Sink endpoint at {}", self.aptx_hd_endpoint_path);

            let mut properties: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
            properties.insert(
                "UUID".to_string(),
                Variant(Box::new(A2DP_SINK_UUID.to_string())),
            );
            properties.insert("Codec".to_string(), Variant(Box::new(A2DP_CODEC_VENDOR)));
            properties.insert(
                "Capabilities".to_string(),
                Variant(Box::new(SbcConfiguration::aptx_hd_sink_capabilities_with_preferred(
                    preferred_sample_rate,
                ))),
            );

            proxy
                .method_call::<(), _, _, _>(
                    MEDIA_INTERFACE,
                    "RegisterEndpoint",
                    (self.aptx_hd_endpoint_path.clone(), properties),
                )
                .await
                .context("Failed to register aptX HD MediaEndpoint with BlueZ")?;
        }

        info!("Successfully registered A2DP Sink endpoints (SBC + aptX HD)");

        Ok(())
    }

    /// Acquire media transport to start streaming
    pub async fn acquire_transport(&self) -> Result<(i32, u16)> {
        let transport_path = self
            .shared
            .lock()
            .unwrap()
            .transport_path
            .clone()
            .context("No transport path available")?;

        info!("Acquiring transport: {}", transport_path);

        let proxy = dbus::nonblock::Proxy::new(
            BLUEZ_SERVICE,
            transport_path,
            Duration::from_secs(5),
            self.conn.clone(),
        );

        // Call Acquire method
        let (fd, read_mtu, _write_mtu): (dbus::arg::OwnedFd, u16, u16) = proxy
            .method_call(MEDIA_TRANSPORT_INTERFACE, "Acquire", ())
            .await
            .context("Failed to acquire transport")?;

        let raw_fd = fd.into_fd();
        info!("Transport acquired: fd={}, read_mtu={}", raw_fd, read_mtu);

        Ok((raw_fd, read_mtu))
    }

    /// Release media transport
    pub async fn release_transport(&self) -> Result<()> {
        let transport_path = self.shared.lock().ok().and_then(|s| s.transport_path.clone());
        
        if let Some(transport_path) = transport_path {
            info!("Releasing transport: {}", transport_path);

            let proxy = dbus::nonblock::Proxy::new(
                BLUEZ_SERVICE,
                transport_path,
                Duration::from_secs(5),
                self.conn.clone(),
            );

            proxy
                .method_call::<(), _, _, _>(MEDIA_TRANSPORT_INTERFACE, "Release", ())
                .await
                .context("Failed to release transport")?;

            info!("Transport released");
        }

        Ok(())
    }
}
