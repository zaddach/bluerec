/// Audio codec handling (SBC decoding, optional MP3 encoding)
use anyhow::{Context, Result};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::codec;
use ffmpeg_next::util::frame::audio::Audio;
use log::{debug, info, warn};

/// SBC decoder using FFmpeg's libavcodec
pub struct SbcDecoder {
    decoder: ffmpeg::decoder::Audio,
    frame_buffer: Vec<i16>,
}

impl SbcDecoder {
    /// Create a new SBC decoder
    pub fn new() -> Result<Self> {
        // Initialize FFmpeg
        ffmpeg::init().context("Failed to initialize FFmpeg")?;
        
        // Find SBC codec
        let _codec = ffmpeg::codec::decoder::find_by_name("sbc")
            .or_else(|| ffmpeg::codec::decoder::find(codec::Id::SBC))
            .context("SBC codec not found in FFmpeg - ensure FFmpeg was compiled with SBC support")?;
        
        // Create decoder context
        let context = codec::context::Context::new();
        let decoder = context.decoder().audio()
            .context("Failed to create audio decoder context")?;
        
        info!("SBC decoder initialized using FFmpeg libavcodec");
        
        Ok(SbcDecoder {
            decoder,
            frame_buffer: Vec::new(),
        })
    }

    /// Decode SBC audio data to PCM
    /// Returns PCM samples as i16
    pub fn decode(&mut self, sbc_data: &[u8]) -> Result<Vec<i16>> {
        if sbc_data.is_empty() {
            return Ok(Vec::new());
        }

        debug!("Decoding {} bytes of SBC data", sbc_data.len());

        // Create a packet from the input data
        let packet = ffmpeg::codec::packet::Packet::copy(sbc_data);
        
        let mut samples = Vec::new();

        // Send packet to decoder
        self.decoder.send_packet(&packet)
            .context("Failed to send packet to SBC decoder")?;

        // Receive decoded frames
        let mut decoded_frame = Audio::empty();
        while self.decoder.receive_frame(&mut decoded_frame).is_ok() {
            // Extract PCM samples from the frame
            samples.extend(self.extract_samples(&decoded_frame)?);
        }

        if !samples.is_empty() {
            debug!("Decoded {} PCM samples from SBC data", samples.len());
        }

        Ok(samples)
    }

    /// Extract i16 PCM samples from an audio frame
    fn extract_samples(&self, frame: &Audio) -> Result<Vec<i16>> {
        let mut samples = Vec::new();
        
        // Get frame parameters
        let channels = frame.channels() as usize;
        let num_samples = frame.samples();
        let format = frame.format();

        debug!("Frame: {} samples, {} channels, format: {:?}", 
               num_samples, channels, format);

        // Handle different sample formats
        match format {
            ffmpeg::format::Sample::I16(sample_type) => {
                // Interleaved i16 - direct copy
                if sample_type == ffmpeg::format::sample::Type::Packed {
                    let data = frame.data(0);
                    let sample_count = num_samples * channels;
                    
                    for i in 0..sample_count {
                        let offset = i * 2;
                        if offset + 1 < data.len() {
                            let sample = i16::from_ne_bytes([data[offset], data[offset + 1]]);
                            samples.push(sample);
                        }
                    }
                } else {
                    // Planar i16 - need to interleave channels
                    for sample_idx in 0..num_samples {
                        for ch in 0..channels {
                            let data = frame.data(ch);
                            let offset = sample_idx * 2;
                            if offset + 1 < data.len() {
                                let sample = i16::from_ne_bytes([data[offset], data[offset + 1]]);
                                samples.push(sample);
                            }
                        }
                    }
                }
            }
            ffmpeg::format::Sample::F32(sample_type) => {
                // f32 samples - convert to i16
                if sample_type == ffmpeg::format::sample::Type::Packed {
                    let data = frame.data(0);
                    let sample_count = num_samples * channels;
                    
                    for i in 0..sample_count {
                        let offset = i * 4;
                        if offset + 3 < data.len() {
                            let bytes = [data[offset], data[offset + 1], data[offset + 2], data[offset + 3]];
                            let float_sample = f32::from_ne_bytes(bytes);
                            let sample = (float_sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
                            samples.push(sample);
                        }
                    }
                } else {
                    // Planar f32 - need to interleave channels
                    for sample_idx in 0..num_samples {
                        for ch in 0..channels {
                            let data = frame.data(ch);
                            let offset = sample_idx * 4;
                            if offset + 3 < data.len() {
                                let bytes = [data[offset], data[offset + 1], data[offset + 2], data[offset + 3]];
                                let float_sample = f32::from_ne_bytes(bytes);
                                let sample = (float_sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
                                samples.push(sample);
                            }
                        }
                    }
                }
            }
            _ => {
                warn!("Unsupported audio format: {:?}, cannot extract samples", format);
            }
        }

        Ok(samples)
    }

    /// Flush any remaining frames from the decoder
    pub fn flush(&mut self) -> Result<Vec<i16>> {
        debug!("Flushing SBC decoder");
        
        // Send flush signal
        self.decoder.send_eof()
            .context("Failed to send EOF to decoder")?;
        
        let mut samples = Vec::new();
        let mut decoded_frame = Audio::empty();
        
        while self.decoder.receive_frame(&mut decoded_frame).is_ok() {
            samples.extend(self.extract_samples(&decoded_frame)?);
        }
        
        Ok(samples)
    }
}
