/// MediaEndpoint D-Bus interface implementation for A2DP
use anyhow::{Context, Result};
use dbus::arg::{RefArg, Variant};
use dbus::Path;
use dbus_crossroads::{Crossroads, IfaceBuilder};
use log::{debug, error, info, warn};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::a2dp::{SbcConfiguration, A2DP_CODEC_SBC};
use crate::avrcp::TrackMetadata;
use crate::recorder::AudioRecorder;

const BLUEZ_SERVICE: &str = "org.bluez";
const MEDIA_INTERFACE: &str = "org.bluez.Media1";
const MEDIA_ENDPOINT_INTERFACE: &str = "org.bluez.MediaEndpoint1";
const MEDIA_TRANSPORT_INTERFACE: &str = "org.bluez.MediaTransport1";

// A2DP UUIDs
const A2DP_SINK_UUID: &str = "0000110B-0000-1000-8000-00805F9B34FB";

/// Shared state for the MediaEndpoint
#[derive(Clone)]
struct MediaEndpointData {
    metadata: Arc<Mutex<TrackMetadata>>,
    recorder: Arc<Mutex<AudioRecorder>>,
    transport_path: Arc<Mutex<Option<Path<'static>>>>,
    sbc_config: Arc<Mutex<Option<SbcConfiguration>>>,
}

pub struct MediaEndpointHandler {
    conn: Arc<dbus::nonblock::SyncConnection>,
    endpoint_path: Path<'static>,
    crossroads: Arc<Mutex<Crossroads>>,
    data: MediaEndpointData,
}

impl MediaEndpointHandler {
    pub fn new(
        conn: Arc<dbus::nonblock::SyncConnection>,
        endpoint_path: Path<'static>,
        metadata: Arc<Mutex<TrackMetadata>>,
        recorder: Arc<Mutex<AudioRecorder>>,
    ) -> Self {
        let data = MediaEndpointData {
            metadata,
            recorder,
            transport_path: Arc::new(Mutex::new(None)),
            sbc_config: Arc::new(Mutex::new(None)),
        };

        let mut crossroads = Crossroads::new();
        
        // Register the MediaEndpoint1 interface
        let iface_token = crossroads.register(MEDIA_ENDPOINT_INTERFACE, |b: &mut IfaceBuilder<MediaEndpointData>| {
            // SetConfiguration method
            b.method(
                "SetConfiguration",
                ("transport", "properties"),
                (),
                |_ctx, data, (transport, properties): (Path, HashMap<String, Variant<Box<dyn RefArg>>>)| {
                    info!("SetConfiguration called for transport: {}", transport);
                    
                    // Store transport path
                    *data.transport_path.lock().unwrap() = Some(transport.into_static());
                    
                    // Extract and parse SBC configuration.
                    // BlueZ sends the selected codec configuration under the "Configuration" key.
                    if let Some(config_variant) = properties.get("Configuration") {
                        if let Some(cfg_iter) = config_variant.0.as_iter() {
                            let cfg_vec: Vec<u8> = cfg_iter
                                .filter_map(|v| v.as_u64().map(|u| u as u8))
                                .collect();

                            debug!("Received configuration: {:?}", cfg_vec);

                            match SbcConfiguration::from_capabilities(&cfg_vec) {
                                Ok(config) => {
                                    info!("Configured SBC: {:?}", config);

                                    *data.sbc_config.lock().unwrap() = Some(config.clone());

                                    if let Ok(mut recorder) = data.recorder.lock() {
                                        recorder.set_audio_config(config.sampling_frequency, config.channels());
                                    }
                                }
                                Err(e) => {
                                    warn!("Failed to parse SBC configuration: {}", e);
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
                |_ctx, _data, (capabilities,): (Vec<u8>,)| {
                    info!("SelectConfiguration called");
                    debug!("Remote capabilities: {:?}", capabilities);

                    // For now we only support SBC. BlueZ will only call this endpoint
                    // for the codec we registered (SBC), but keeping this defensive
                    // makes debugging easier.
                    if capabilities.len() < 4 {
                        return Err(dbus::MethodErr::failed(&format!(
                            "Invalid SBC capabilities length: {}",
                            capabilities.len()
                        )));
                    }
                    
                    // Parse remote capabilities and select best configuration
                    let config = SbcConfiguration::from_capabilities(&capabilities)
                        .map_err(|e| {
                            error!("Failed to parse capabilities: {}", e);
                            dbus::MethodErr::failed(&format!("Invalid capabilities: {}", e))
                        })?;
                    
                    info!("Selected configuration: {:?}", config);
                    
                    Ok((config.to_capabilities(),))
                },
            );
            
            // ClearConfiguration method
            b.method(
                "ClearConfiguration",
                ("transport",),
                (),
                |_ctx, data, (transport,): (Path,)| {
                    info!("ClearConfiguration called for transport: {}", transport);
                    
                    // Clear transport path
                    *data.transport_path.lock().unwrap() = None;
                    
                    // Clear SBC config
                    *data.sbc_config.lock().unwrap() = None;
                    
                    // Stop recording
                    if let Ok(mut recorder) = data.recorder.lock() {
                        if let Err(e) = recorder.stop_recording() {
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
                        if let Err(e) = recorder.stop_recording() {
                            error!("Failed to stop recording during release: {}", e);
                        }
                    }
                    
                    Ok(())
                },
            );
        });
        
        // Insert the endpoint object
        crossroads.insert(endpoint_path.clone(), &[iface_token], data.clone());

        Self {
            conn,
            endpoint_path,
            crossroads: Arc::new(Mutex::new(crossroads)),
            data,
        }
    }
    
    /// Get the crossroads instance for message handling
    pub fn get_crossroads(&self) -> Arc<Mutex<Crossroads>> {
        self.crossroads.clone()
    }
    
    /// Get the transport path if available
    pub fn get_transport_path(&self) -> Option<Path<'static>> {
        self.data.transport_path.lock().unwrap().clone()
    }

    /// Register the MediaEndpoint with BlueZ Media interface
    pub async fn register_endpoint(&self, adapter: &str) -> Result<()> {
        let media_path = format!("/org/bluez/{}", adapter);
        
        info!("Registering A2DP Sink endpoint at {}", self.endpoint_path);

        // Prepare endpoint properties
        let mut properties: HashMap<String, Variant<Box<dyn RefArg>>> = HashMap::new();
        
        properties.insert(
            "UUID".to_string(),
            Variant(Box::new(A2DP_SINK_UUID.to_string())),
        );
        
        properties.insert(
            "Codec".to_string(),
            Variant(Box::new(A2DP_CODEC_SBC)),
        );
        
        properties.insert(
            "Capabilities".to_string(),
            Variant(Box::new(SbcConfiguration::default_sink_capabilities())),
        );

        // Call RegisterEndpoint on org.bluez.Media1
        let proxy = dbus::nonblock::Proxy::new(
            BLUEZ_SERVICE,
            media_path,
            Duration::from_secs(5),
            self.conn.clone(),
        );

        proxy
            .method_call::<(), _, _, _>(
                MEDIA_INTERFACE,
                "RegisterEndpoint",
                (self.endpoint_path.clone(), properties),
            )
            .await
            .context("Failed to register MediaEndpoint with BlueZ")?;

        info!("Successfully registered A2DP Sink endpoint");

        Ok(())
    }

    /// Acquire media transport to start streaming
    pub async fn acquire_transport(&self) -> Result<(i32, u16)> {
        let transport_path = self
            .data.transport_path
            .lock()
            .unwrap()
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
        let transport_path = self.data.transport_path.lock().unwrap().clone();
        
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
