/// MediaEndpoint D-Bus interface implementation for A2DP
use anyhow::{Context, Result};
use dbus::arg::{RefArg, Variant};
use dbus::Path;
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
const PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";

// A2DP UUIDs
const A2DP_SINK_UUID: &str = "0000110B-0000-1000-8000-00805F9B34FB";
const A2DP_SOURCE_UUID: &str = "0000110A-0000-1000-8000-00805F9B34FB";

pub struct MediaEndpointHandler {
    conn: Arc<dbus::nonblock::SyncConnection>,
    endpoint_path: Path<'static>,
    metadata: Arc<Mutex<TrackMetadata>>,
    recorder: Arc<Mutex<AudioRecorder>>,
    transport_path: Arc<Mutex<Option<Path<'static>>>>,
}

impl MediaEndpointHandler {
    pub fn new(
        conn: Arc<dbus::nonblock::SyncConnection>,
        endpoint_path: Path<'static>,
        metadata: Arc<Mutex<TrackMetadata>>,
        recorder: Arc<Mutex<AudioRecorder>>,
    ) -> Self {
        Self {
            conn,
            endpoint_path,
            metadata,
            recorder,
            transport_path: Arc::new(Mutex::new(None)),
        }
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

        // Set up D-Bus object path handlers for the endpoint
        // In a real implementation, you would use dbus-crossroads or similar
        // to properly handle incoming method calls to the endpoint

        Ok(())
    }

    /// Handle SetConfiguration method call from BlueZ
    pub fn handle_set_configuration(
        &self,
        transport: Path<'static>,
        properties: HashMap<String, Variant<Box<dyn RefArg>>>,
    ) -> Result<()> {
        info!("SetConfiguration called for transport: {}", transport);

        // Extract configuration from properties
        if let Some(caps_variant) = properties.get("Capabilities") {
            if let Some(caps) = caps_variant.as_iter() {
                let caps_vec: Vec<u8> = caps
                    .filter_map(|v| v.as_u64().map(|u| u as u8))
                    .collect();
                
                debug!("Received capabilities: {:?}", caps_vec);
                
                // Parse SBC configuration
                match SbcConfiguration::from_capabilities(&caps_vec) {
                    Ok(config) => {
                        info!("Configured SBC: {:?}", config);
                        
                        // Update recorder with configuration
                        if let Ok(mut recorder) = self.recorder.lock() {
                            recorder.set_audio_config(
                                config.sampling_frequency,
                                config.channels(),
                            );
                        }
                    }
                    Err(e) => {
                        warn!("Failed to parse SBC configuration: {}", e);
                    }
                }
            }
        }

        // Store transport path for later use
        *self.transport_path.lock().unwrap() = Some(transport);

        Ok(())
    }

    /// Handle SelectConfiguration method call from BlueZ
    pub fn handle_select_configuration(&self, capabilities: Vec<u8>) -> Result<Vec<u8>> {
        info!("SelectConfiguration called");
        debug!("Remote capabilities: {:?}", capabilities);

        // Parse remote capabilities and select best configuration
        let config = SbcConfiguration::from_capabilities(&capabilities)
            .context("Failed to parse remote capabilities")?;

        info!("Selected configuration: {:?}", config);

        // Return our selected configuration
        Ok(config.to_capabilities())
    }

    /// Handle ClearConfiguration method call from BlueZ
    pub fn handle_clear_configuration(&self, transport: Path) -> Result<()> {
        info!("ClearConfiguration called for transport: {}", transport);

        // Stop any ongoing recording
        if let Ok(mut recorder) = self.recorder.lock() {
            if let Err(e) = recorder.stop_recording() {
                error!("Failed to stop recording: {}", e);
            }
        }

        // Clear transport path
        *self.transport_path.lock().unwrap() = None;

        // Clear metadata
        if let Ok(mut metadata) = self.metadata.lock() {
            metadata.clear();
        }

        Ok(())
    }

    /// Handle Release method call from BlueZ
    pub fn handle_release(&self) -> Result<()> {
        info!("Release called - endpoint is being unregistered");

        // Clean up any resources
        if let Ok(mut recorder) = self.recorder.lock() {
            if let Err(e) = recorder.stop_recording() {
                error!("Failed to stop recording during release: {}", e);
            }
        }

        Ok(())
    }

    /// Acquire media transport to start streaming
    pub async fn acquire_transport(&self) -> Result<(i32, u16)> {
        let transport_path = self
            .transport_path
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
        if let Some(transport_path) = self.transport_path.lock().unwrap().clone() {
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
