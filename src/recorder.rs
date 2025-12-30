/// Audio recording functionality
use anyhow::{Context, Result};
use hound::{WavSpec, WavWriter};
use log::{debug, info, warn};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::codec::SbcDecoder;

pub struct AudioRecorder {
    output_dir: PathBuf,
    compress_mp3: bool,
    current_recording: Option<Recording>,
    sample_rate: u32,
    channels: u16,
}

struct Recording {
    wav_writer: WavWriter<std::io::BufWriter<File>>,
    temp_path: PathBuf,
    final_path: PathBuf,
    sample_count: usize,
}

impl AudioRecorder {
    pub fn new(output_dir: PathBuf, compress_mp3: bool) -> Self {
        Self {
            output_dir,
            compress_mp3,
            current_recording: None,
            sample_rate: 44100,
            channels: 2,
        }
    }

    pub fn set_audio_config(&mut self, sample_rate: u32, channels: u16) {
        info!(
            "Audio configuration: {}Hz, {} channels",
            sample_rate, channels
        );
        self.sample_rate = sample_rate;
        self.channels = channels;
    }

    /// Start a new recording
    pub fn start_recording(&mut self, filename: &str) -> Result<()> {
        // Stop any existing recording
        if self.current_recording.is_some() {
            self.stop_recording()?;
        }

        // Create filename with timestamp if not unique
        let _timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        let temp_filename = format!("{}.temp.wav", filename);
        let temp_path = self.output_dir.join(&temp_filename);

        let final_filename = if self.compress_mp3 {
            format!("{}.mp3", filename)
        } else {
            format!("{}.wav", filename)
        };
        let final_path = self.output_dir.join(&final_filename);

        info!("Starting recording: {}", final_path.display());

        // Create WAV writer
        let spec = WavSpec {
            channels: self.channels,
            sample_rate: self.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };

        let wav_writer = WavWriter::create(&temp_path, spec)
            .context("Failed to create WAV file")?;

        self.current_recording = Some(Recording {
            wav_writer,
            temp_path,
            final_path,
            sample_count: 0,
        });

        Ok(())
    }

    /// Write audio samples to the current recording
    pub fn write_samples(&mut self, samples: &[i16]) -> Result<()> {
        if let Some(ref mut recording) = self.current_recording {
            for &sample in samples {
                recording
                    .wav_writer
                    .write_sample(sample)
                    .context("Failed to write WAV sample")?;
            }
            recording.sample_count += samples.len();
            
            if recording.sample_count % (self.sample_rate as usize * 10) == 0 {
                debug!(
                    "Recorded {} samples (~{} seconds)",
                    recording.sample_count,
                    recording.sample_count / self.sample_rate as usize
                );
            }
        } else {
            warn!("Attempted to write samples without active recording");
        }

        Ok(())
    }

    /// Stop the current recording and finalize the file
    pub fn stop_recording(&mut self) -> Result<()> {
        if let Some(recording) = self.current_recording.take() {
            info!(
                "Stopping recording: {} samples recorded",
                recording.sample_count
            );

            // Finalize WAV file
            recording
                .wav_writer
                .finalize()
                .context("Failed to finalize WAV file")?;

            // If MP3 compression is enabled, convert to MP3
            if self.compress_mp3 {
                info!("Compressing to MP3...");
                match self.compress_to_mp3(&recording.temp_path, &recording.final_path) {
                    Ok(_) => {
                        info!("Successfully compressed to MP3");
                        // Remove temporary WAV file
                        std::fs::remove_file(&recording.temp_path)
                            .unwrap_or_else(|e| {
                                warn!("Failed to remove temp file: {}", e);
                            });
                    }
                    Err(e) => {
                        warn!("Failed to compress to MP3: {}", e);
                        warn!("Keeping WAV file instead");
                        // Move temp WAV to final location with .wav extension
                        let wav_path = recording.final_path.with_extension("wav");
                        std::fs::rename(&recording.temp_path, &wav_path)
                            .context("Failed to rename temp WAV file")?;
                    }
                }
            } else {
                // Just rename temp file to final location
                std::fs::rename(&recording.temp_path, &recording.final_path)
                    .context("Failed to rename recording file")?;
            }

            info!("Recording saved: {}", recording.final_path.display());
        }

        Ok(())
    }

    /// Compress a WAV file to MP3
    #[cfg(feature = "mp3")]
    fn compress_to_mp3(&self, wav_path: &Path, mp3_path: &Path) -> Result<()> {
        use hound::WavReader;

        // Read WAV file
        let mut reader = WavReader::open(wav_path)
            .context("Failed to open WAV file for MP3 conversion")?;

        let spec = reader.spec();
        let samples: Vec<i16> = reader
            .samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .context("Failed to read WAV samples")?;

        // Create MP3 encoder
        let mut encoder = Mp3Encoder::new(
            spec.sample_rate,
            spec.channels as u8,
            192, // 192 kbps bitrate
        )?;

        // Encode to MP3
        encoder.encode_file(&samples, spec.channels, mp3_path)?;

        Ok(())
    }

    #[cfg(not(feature = "mp3"))]
    fn compress_to_mp3(&self, _wav_path: &Path, _mp3_path: &Path) -> Result<()> {
        anyhow::bail!("MP3 compression not enabled. Compile with --features mp3");
    }

    /// Process incoming SBC data
    pub fn process_sbc_data(&mut self, sbc_data: &[u8]) -> Result<()> {
        // Decode SBC to PCM
        let mut decoder = SbcDecoder::new();
        let pcm_samples = decoder.decode(sbc_data)?;

        // Write to current recording
        if !pcm_samples.is_empty() {
            self.write_samples(&pcm_samples)?;
        }

        Ok(())
    }
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        // Ensure recording is stopped when recorder is dropped
        let _ = self.stop_recording();
    }
}
