/// Audio recording functionality
use anyhow::{Context, Result};
use hound::{WavSpec, WavWriter};
use log::{debug, info, warn};
use std::fs::File;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub use crate::codec::SbcDecoder;

pub struct AudioRecorder {
    output_dir: PathBuf,
    current_recording: Option<Recording>,
    sample_rate: u32,
    channels: u16,
    sample_bits: u16,
    recording_counter: u32,
}

struct Recording {
    wav_writer: WavWriter<std::io::BufWriter<File>>,
    temp_path: PathBuf,
    counter: u32,
    timestamp: u64,
    sample_count: usize,
}

impl AudioRecorder {
    pub fn new(output_dir: PathBuf) -> Self {
        Self {
            output_dir,
            current_recording: None,
            sample_rate: 44100,
            channels: 2,
            sample_bits: 16,
            recording_counter: 0,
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

    pub fn set_sample_bits(&mut self, sample_bits: u16) {
        let sample_bits = if sample_bits == 32 { 32 } else { 16 };
        info!("Audio sample format: {}-bit PCM", sample_bits);
        self.sample_bits = sample_bits;
    }

    /// Set the starting counter for recordings. The first recording will be
    /// numbered using this value.
    pub fn set_starting_counter(&mut self, start: u32) {
        // To ensure the first call to start_recording increments into the
        // requested start value, store start - 1. Use saturating_sub to avoid
        // underflow when start is 0.
        self.recording_counter = start.saturating_sub(1);
        info!("Recording counter set to {}", start);
    }

    pub fn audio_config(&self) -> (u32, u16) {
        (self.sample_rate, self.channels)
    }

    pub fn audio_format(&self) -> u16 {
        self.sample_bits
    }

    pub fn is_recording(&self) -> bool {
        self.current_recording.is_some()
    }

    /// Start a new recording
    pub fn start_recording(&mut self, filename: Option<String>) -> Result<()> {
        // Stop any existing recording
        if self.current_recording.is_some() {
            self.stop_recording(None)?;
        }

        // Create filename with timestamp if not unique
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        // Increment recording counter
        self.recording_counter += 1;

        let _base_name = filename.unwrap_or_else(|| format!("recording_{}", timestamp));

        // The final filename will be chosen at stop time (so metadata is current).
        // Use a stable temp filename while recording.
        let temp_filename = format!("{:03}_{}.temp.wav", self.recording_counter, timestamp);
        let temp_path = self.output_dir.join(&temp_filename);

        info!("Starting recording: {} (temp)", temp_path.display());

        // Create WAV writer
        let spec = WavSpec {
            channels: self.channels,
            sample_rate: self.sample_rate,
            bits_per_sample: self.sample_bits,
            sample_format: hound::SampleFormat::Int,
        };

        let wav_writer = WavWriter::create(&temp_path, spec)
            .context("Failed to create WAV file")?;

        self.current_recording = Some(Recording {
            wav_writer,
            temp_path,
            counter: self.recording_counter,
            timestamp,
            sample_count: 0,
        });

        Ok(())
    }

    /// Write 16-bit PCM samples to the current recording
    pub fn write_samples_i16(&mut self, samples: &[i16]) -> Result<()> {
        if let Some(ref mut recording) = self.current_recording {
            if self.sample_bits != 16 {
                anyhow::bail!("Attempted to write i16 samples to {}-bit WAV", self.sample_bits);
            }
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

    /// Write 32-bit PCM samples to the current recording
    pub fn write_samples_i32(&mut self, samples: &[i32]) -> Result<()> {
        if let Some(ref mut recording) = self.current_recording {
            if self.sample_bits != 32 {
                anyhow::bail!("Attempted to write i32 samples to {}-bit WAV", self.sample_bits);
            }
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
    pub fn stop_recording(&mut self, filename: Option<String>) -> Result<()> {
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

            let base_name = filename.unwrap_or_else(|| format!("recording_{}", recording.timestamp));
            let final_filename = format!("{:03}_{}.wav", recording.counter, base_name);
            let final_path = self.output_dir.join(&final_filename);

            // Rename temp file to final location
            std::fs::rename(&recording.temp_path, &final_path)
                .context("Failed to rename recording file")?;

            info!("Recording saved: {}", final_path.display());
        }

        Ok(())
    }

    /// Process incoming SBC data
    pub fn process_sbc_data(&mut self, sbc_data: &[u8], decoder: &mut SbcDecoder) -> Result<()> {
        // Decode SBC to PCM
        let pcm_samples = decoder.decode(sbc_data)?;

        // Write to current recording
        if !pcm_samples.is_empty() {
            self.write_samples_i16(&pcm_samples)?;
        }

        Ok(())
    }
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        // Ensure recording is stopped when recorder is dropped
        let _ = self.stop_recording(None);
    }
}
