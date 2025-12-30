use anyhow::{Context, Result};
use clap::Parser;
use dbus::Path;
use dbus_tokio::connection;
use log::info;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time;

mod a2dp;
mod avrcp;
mod codec;
mod media_endpoint;
mod recorder;

use media_endpoint::MediaEndpointHandler;
use recorder::AudioRecorder;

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

    /// Compress recorded audio to MP3 format (requires 'mp3' feature)
    #[arg(short, long)]
    compress: bool,

    /// Enable verbose debug logging
    #[arg(short, long)]
    verbose: bool,

    /// Bluetooth adapter to use (e.g., hci0)
    #[arg(short, long, default_value = "hci0")]
    adapter: String,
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
    info!("Compress to MP3: {}", args.compress);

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
    let recorder = Arc::new(Mutex::new(AudioRecorder::new(
        args.output.clone(),
        args.compress,
    )));

    // Create and register MediaEndpoint for A2DP Sink
    let endpoint_path = Path::from(format!("/org/bluez/{}/endpoint/a2dp_sink", args.adapter));
    let handler = MediaEndpointHandler::new(
        conn.clone(),
        endpoint_path.clone(),
        metadata.clone(),
        recorder.clone(),
    );

    // Register the MediaEndpoint with BlueZ
    handler.register_endpoint(&args.adapter).await?;

    info!("A2DP MediaEndpoint registered successfully");
    info!("Waiting for Bluetooth connections...");

    // Keep the application running
    loop {
        time::sleep(Duration::from_secs(1)).await;
    }
}

