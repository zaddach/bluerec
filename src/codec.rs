/// Audio codec handling (SBC decoding, optional MP3 encoding)
use anyhow::{Context, Result};
use ffmpeg_next as ffmpeg;
use ffmpeg_next::codec;
use ffmpeg_next::util::frame::audio::Audio;
use log::{debug, info, warn};

use crate::a2dp::A2dpCodecKind;

#[derive(Debug, Clone)]
pub enum PcmSamples {
    I16(Vec<i16>),
    I32(Vec<i32>),
}

impl PcmSamples {
    pub fn is_empty(&self) -> bool {
        match self {
            PcmSamples::I16(v) => v.is_empty(),
            PcmSamples::I32(v) => v.is_empty(),
        }
    }
}

pub enum AudioDecoder {
    Sbc(SbcDecoder),
    AptxHd(FfmpegPacketDecoder),
}

impl AudioDecoder {
    pub fn new(codec_kind: A2dpCodecKind, sample_rate: u32, channels: u16) -> Result<Self> {
        match codec_kind {
            A2dpCodecKind::Sbc => Ok(AudioDecoder::Sbc(SbcDecoder::new_with_config(
                sample_rate, channels,
            )?)),
            A2dpCodecKind::AptxHd => Ok(AudioDecoder::AptxHd(FfmpegPacketDecoder::new_with_config(
                "aptx_hd",
                sample_rate,
                channels,
            )?)),
        }
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<PcmSamples> {
        match self {
            AudioDecoder::Sbc(d) => Ok(PcmSamples::I16(d.decode(data)?)),
            AudioDecoder::AptxHd(d) => Ok(PcmSamples::I32(d.decode_i32(data)?)),
        }
    }

    pub fn flush(&mut self) -> Result<PcmSamples> {
        match self {
            AudioDecoder::Sbc(d) => Ok(PcmSamples::I16(d.flush()?)),
            AudioDecoder::AptxHd(d) => Ok(PcmSamples::I32(d.flush_i32()?)),
        }
    }
}

/// SBC decoder using FFmpeg's libavcodec
pub struct SbcDecoder {
    decoder: ffmpeg::decoder::Audio,
    pending: Vec<u8>,
}

fn extract_pcm_samples(frame: &Audio) -> Result<Vec<i16>> {
    let mut samples = Vec::new();

    let channels = frame.channels() as usize;
    let num_samples = frame.samples();
    let format = frame.format();

    debug!(
        "Frame: {} samples, {} channels, format: {:?}",
        num_samples, channels, format
    );

    match format {
        ffmpeg::format::Sample::I16(sample_type) => {
            if sample_type == ffmpeg::format::sample::Type::Planar {
                for sample_idx in 0..num_samples {
                    for ch in 0..channels {
                        let plane = frame.plane::<i16>(ch);
                        if sample_idx < plane.len() {
                            samples.push(plane[sample_idx]);
                        }
                    }
                }
            } else {
                let data = frame.data(0);
                let expected_bytes = num_samples * channels * 2;

                if channels > 1 && data.len() < expected_bytes {
                    debug!(
                        "Packed i16 data len {} < expected {}; falling back to planar interleave",
                        data.len(),
                        expected_bytes
                    );
                    for sample_idx in 0..num_samples {
                        for ch in 0..channels {
                            let plane = frame.plane::<i16>(ch);
                            if sample_idx < plane.len() {
                                samples.push(plane[sample_idx]);
                            }
                        }
                    }
                } else {
                    let mut i = 0;
                    while (i + 1) < data.len() && (i / 2) < (num_samples * channels) {
                        samples.push(i16::from_ne_bytes([data[i], data[i + 1]]));
                        i += 2;
                    }
                }
            }
        }
        ffmpeg::format::Sample::I32(sample_type) => {
            // Down-convert to i16 by taking the high 16 bits.
            if sample_type == ffmpeg::format::sample::Type::Planar {
                for sample_idx in 0..num_samples {
                    for ch in 0..channels {
                        let plane = frame.plane::<i32>(ch);
                        if sample_idx < plane.len() {
                            let v = plane[sample_idx];
                            let s = (v >> 16).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                            samples.push(s);
                        }
                    }
                }
            } else {
                let data = frame.data(0);
                let expected_bytes = num_samples * channels * 4;

                if channels > 1 && data.len() < expected_bytes {
                    debug!(
                        "Packed i32 data len {} < expected {}; falling back to planar interleave",
                        data.len(),
                        expected_bytes
                    );
                    for sample_idx in 0..num_samples {
                        for ch in 0..channels {
                            let plane = frame.plane::<i32>(ch);
                            if sample_idx < plane.len() {
                                let v = plane[sample_idx];
                                let s = (v >> 16).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                                samples.push(s);
                            }
                        }
                    }
                } else {
                    let mut offset = 0;
                    let mut sample_index = 0usize;
                    while offset + 3 < data.len() && sample_index < (num_samples * channels) {
                        let bytes = [
                            data[offset],
                            data[offset + 1],
                            data[offset + 2],
                            data[offset + 3],
                        ];
                        let v = i32::from_ne_bytes(bytes);
                        let s = (v >> 16).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                        samples.push(s);
                        offset += 4;
                        sample_index += 1;
                    }
                }
            }
        }
        ffmpeg::format::Sample::F32(sample_type) => {
            if sample_type == ffmpeg::format::sample::Type::Planar {
                for sample_idx in 0..num_samples {
                    for ch in 0..channels {
                        let plane = frame.plane::<f32>(ch);
                        if sample_idx < plane.len() {
                            let float_sample = plane[sample_idx];
                            let sample = (float_sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
                            samples.push(sample);
                        }
                    }
                }
            } else {
                let data = frame.data(0);
                let expected_bytes = num_samples * channels * 4;

                if channels > 1 && data.len() < expected_bytes {
                    debug!(
                        "Packed f32 data len {} < expected {}; falling back to planar interleave",
                        data.len(),
                        expected_bytes
                    );
                    for sample_idx in 0..num_samples {
                        for ch in 0..channels {
                            let plane = frame.plane::<f32>(ch);
                            if sample_idx < plane.len() {
                                let float_sample = plane[sample_idx];
                                let sample =
                                    (float_sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
                                samples.push(sample);
                            }
                        }
                    }
                } else {
                    let mut offset = 0;
                    let mut sample_index = 0usize;
                    while offset + 3 < data.len() && sample_index < (num_samples * channels) {
                        let bytes = [
                            data[offset],
                            data[offset + 1],
                            data[offset + 2],
                            data[offset + 3],
                        ];
                        let float_sample = f32::from_ne_bytes(bytes);
                        let sample = (float_sample * 32767.0).clamp(-32768.0, 32767.0) as i16;
                        samples.push(sample);
                        offset += 4;
                        sample_index += 1;
                    }
                }
            }
        }
        _ => warn!("Unsupported audio format: {:?}, cannot extract samples", format),
    }

    Ok(samples)
}

fn extract_pcm_samples_i32(frame: &Audio) -> Result<Vec<i32>> {
    let mut samples = Vec::new();

    let channels = frame.channels() as usize;
    let num_samples = frame.samples();
    let format = frame.format();

    match format {
        ffmpeg::format::Sample::I32(sample_type) => {
            if sample_type == ffmpeg::format::sample::Type::Planar {
                for sample_idx in 0..num_samples {
                    for ch in 0..channels {
                        let plane = frame.plane::<i32>(ch);
                        if sample_idx < plane.len() {
                            samples.push(plane[sample_idx]);
                        }
                    }
                }
            } else {
                let data = frame.data(0);
                let expected_bytes = num_samples * channels * 4;

                if channels > 1 && data.len() < expected_bytes {
                    debug!(
                        "Packed i32 data len {} < expected {}; falling back to planar interleave",
                        data.len(),
                        expected_bytes
                    );
                    for sample_idx in 0..num_samples {
                        for ch in 0..channels {
                            let plane = frame.plane::<i32>(ch);
                            if sample_idx < plane.len() {
                                samples.push(plane[sample_idx]);
                            }
                        }
                    }
                } else {
                    let mut offset = 0;
                    let mut sample_index = 0usize;
                    while offset + 3 < data.len() && sample_index < (num_samples * channels) {
                        let bytes = [
                            data[offset],
                            data[offset + 1],
                            data[offset + 2],
                            data[offset + 3],
                        ];
                        samples.push(i32::from_ne_bytes(bytes));
                        offset += 4;
                        sample_index += 1;
                    }
                }
            }
        }
        ffmpeg::format::Sample::I16(sample_type) => {
            // Up-convert i16 into i32 container.
            if sample_type == ffmpeg::format::sample::Type::Planar {
                for sample_idx in 0..num_samples {
                    for ch in 0..channels {
                        let plane = frame.plane::<i16>(ch);
                        if sample_idx < plane.len() {
                            samples.push((plane[sample_idx] as i32) << 16);
                        }
                    }
                }
            } else {
                let data = frame.data(0);
                let expected_bytes = num_samples * channels * 2;

                if channels > 1 && data.len() < expected_bytes {
                    debug!(
                        "Packed i16 data len {} < expected {}; falling back to planar interleave",
                        data.len(),
                        expected_bytes
                    );
                    for sample_idx in 0..num_samples {
                        for ch in 0..channels {
                            let plane = frame.plane::<i16>(ch);
                            if sample_idx < plane.len() {
                                samples.push((plane[sample_idx] as i32) << 16);
                            }
                        }
                    }
                } else {
                    let mut i = 0;
                    while (i + 1) < data.len() && (i / 2) < (num_samples * channels) {
                        let s = i16::from_ne_bytes([data[i], data[i + 1]]);
                        samples.push((s as i32) << 16);
                        i += 2;
                    }
                }
            }
        }
        ffmpeg::format::Sample::F32(sample_type) => {
            // Map [-1,1] float into full i32 range.
            let to_i32 = |f: f32| -> i32 {
                let v = (f.clamp(-1.0, 1.0) * (i32::MAX as f32)).round() as i64;
                v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
            };
            if sample_type == ffmpeg::format::sample::Type::Planar {
                for sample_idx in 0..num_samples {
                    for ch in 0..channels {
                        let plane = frame.plane::<f32>(ch);
                        if sample_idx < plane.len() {
                            samples.push(to_i32(plane[sample_idx]));
                        }
                    }
                }
            } else {
                let data = frame.data(0);
                let expected_bytes = num_samples * channels * 4;

                if channels > 1 && data.len() < expected_bytes {
                    debug!(
                        "Packed f32 data len {} < expected {}; falling back to planar interleave",
                        data.len(),
                        expected_bytes
                    );
                    for sample_idx in 0..num_samples {
                        for ch in 0..channels {
                            let plane = frame.plane::<f32>(ch);
                            if sample_idx < plane.len() {
                                samples.push(to_i32(plane[sample_idx]));
                            }
                        }
                    }
                } else {
                    let mut offset = 0;
                    let mut sample_index = 0usize;
                    while offset + 3 < data.len() && sample_index < (num_samples * channels) {
                        let bytes = [
                            data[offset],
                            data[offset + 1],
                            data[offset + 2],
                            data[offset + 3],
                        ];
                        samples.push(to_i32(f32::from_ne_bytes(bytes)));
                        offset += 4;
                        sample_index += 1;
                    }
                }
            }
        }
        _ => warn!(
            "Unsupported audio format: {:?}, cannot extract i32 samples",
            format
        ),
    }

    Ok(samples)
}

impl SbcDecoder {
    /// Create a new SBC decoder
    pub fn new() -> Result<Self> {
        Self::new_with_config(44100, 2)
    }

    pub fn new_with_config(sample_rate: u32, channels: u16) -> Result<Self> {
        ffmpeg::init().context("Failed to initialize FFmpeg")?;

        let sbc_codec = ffmpeg::codec::decoder::find_by_name("sbc")
            .or_else(|| ffmpeg::codec::decoder::find(codec::Id::SBC))
            .context("SBC codec not found in FFmpeg - ensure FFmpeg was compiled with SBC support")?;

        let context = codec::context::Context::new();
        let mut decoder = context
            .decoder()
            .open_as(sbc_codec)
            .context("Failed to open SBC decoder")?
            .audio()
            .context("Failed to create SBC audio decoder")?;

        // Hint negotiated output format to FFmpeg. Some SBC decoder builds are fragile
        // when these are unset/default.
        let layout = if channels == 1 {
            ffmpeg::channel_layout::ChannelLayout::MONO
        } else {
            ffmpeg::channel_layout::ChannelLayout::STEREO
        };
        decoder.set_channel_layout(layout);
        unsafe {
            (*decoder.as_mut_ptr()).sample_rate = sample_rate as i32;
        }

        info!(
            "SBC decoder initialized using FFmpeg libavcodec ({} Hz, {} ch)",
            sample_rate, channels
        );

        Ok(SbcDecoder {
            decoder,
            pending: Vec::new(),
        })
    }

    /// Decode SBC audio data to PCM
    /// Returns PCM samples as i16
    pub fn decode(&mut self, sbc_data: &[u8]) -> Result<Vec<i16>> {
        if sbc_data.is_empty() {
            return Ok(Vec::new());
        }

        // A2DP commonly delivers multiple SBC frames per packet and may fragment frames.
        // Buffer bytes and decode frame-by-frame based on SBC syncword + header.
        self.pending.extend_from_slice(sbc_data);
        debug!("Decoding {} bytes of SBC data (pending={})", sbc_data.len(), self.pending.len());

        let mut samples = Vec::new();

        loop {
            // Find SBC syncword (0x9C)
            let sync_pos = match self.pending.iter().position(|b| *b == 0x9C) {
                Some(p) => p,
                None => {
                    // Keep a small tail in case syncword straddles packet boundary
                    if self.pending.len() > 3 {
                        self.pending.drain(..self.pending.len() - 3);
                    }
                    break;
                }
            };

            if sync_pos > 0 {
                self.pending.drain(..sync_pos);
            }

            // Need at least 4 bytes for SBC header
            if self.pending.len() < 4 {
                break;
            }

            let frame_len = match sbc_frame_length(&self.pending[..4]) {
                Some(n) if n >= 4 && n <= 1024 => n,
                _ => {
                    // Bad header; skip one byte and retry
                    self.pending.drain(..1);
                    continue;
                }
            };

            if self.pending.len() < frame_len {
                // Wait for more bytes
                break;
            }

            let frame: Vec<u8> = self.pending.drain(..frame_len).collect();
            let packet = ffmpeg::codec::packet::Packet::copy(&frame);

            self.decoder
                .send_packet(&packet)
                .context("Failed to send packet to SBC decoder")?;

            let mut decoded_frame = Audio::empty();
            while self.decoder.receive_frame(&mut decoded_frame).is_ok() {
                samples.extend(extract_pcm_samples(&decoded_frame)?);
            }
        }

        if !samples.is_empty() {
            debug!("Decoded {} PCM samples", samples.len());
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
            samples.extend(extract_pcm_samples(&decoded_frame)?);
        }
        
        Ok(samples)
    }
}

pub struct FfmpegPacketDecoder {
    decoder: ffmpeg::decoder::Audio,
}

impl FfmpegPacketDecoder {
    pub fn new_with_config(codec_name: &'static str, sample_rate: u32, channels: u16) -> Result<Self> {
        ffmpeg::init().context("Failed to initialize FFmpeg")?;

        let codec = ffmpeg::codec::decoder::find_by_name(codec_name)
            .with_context(|| format!("Codec '{}' not found in FFmpeg", codec_name))?;

        let mut context = codec::context::Context::new();

        // Some decoders (notably aptx/aptx_hd in newer FFmpeg) require the channel
        // layout to be set before opening.
        unsafe {
            let ctx = context.as_mut_ptr();
            (*ctx).sample_rate = sample_rate as i32;
            // FFmpeg 5+ uses AVChannelLayout (ch_layout). Set a default layout
            // for the requested channel count.
            ffmpeg::sys::av_channel_layout_default(&mut (*ctx).ch_layout, channels as i32);
        }

        let mut decoder = context
            .decoder()
            .open_as(codec)
            .with_context(|| format!("Failed to open '{}' decoder", codec_name))?
            .audio()
            .with_context(|| format!("Failed to create '{}' audio decoder", codec_name))?;

        // Keep these hints as well (won't hurt), even though the critical part is
        // setting ch_layout before open.
        let layout = if channels == 1 {
            ffmpeg::channel_layout::ChannelLayout::MONO
        } else {
            ffmpeg::channel_layout::ChannelLayout::STEREO
        };
        decoder.set_channel_layout(layout);

        info!("{} decoder initialized using FFmpeg libavcodec", codec_name);

        Ok(Self { decoder })
    }

    pub fn decode(&mut self, data: &[u8]) -> Result<Vec<i16>> {
        if data.is_empty() {
            return Ok(Vec::new());
        }

        let packet = ffmpeg::codec::packet::Packet::copy(data);
        self.decoder
            .send_packet(&packet)
            .context("Failed to send packet to decoder")?;

        let mut samples = Vec::new();
        let mut decoded_frame = Audio::empty();
        while self.decoder.receive_frame(&mut decoded_frame).is_ok() {
            samples.extend(extract_pcm_samples(&decoded_frame)?);
        }

        Ok(samples)
    }

    pub fn decode_i32(&mut self, data: &[u8]) -> Result<Vec<i32>> {
        if data.is_empty() {
            return Ok(Vec::new());
        }

        let packet = ffmpeg::codec::packet::Packet::copy(data);
        self.decoder
            .send_packet(&packet)
            .context("Failed to send packet to decoder")?;

        let mut samples = Vec::new();
        let mut decoded_frame = Audio::empty();
        while self.decoder.receive_frame(&mut decoded_frame).is_ok() {
            samples.extend(extract_pcm_samples_i32(&decoded_frame)?);
        }

        Ok(samples)
    }

    pub fn flush(&mut self) -> Result<Vec<i16>> {
        self.decoder.send_eof().context("Failed to send EOF")?;

        let mut samples = Vec::new();
        let mut decoded_frame = Audio::empty();
        while self.decoder.receive_frame(&mut decoded_frame).is_ok() {
            samples.extend(extract_pcm_samples(&decoded_frame)?);
        }

        Ok(samples)
    }

    pub fn flush_i32(&mut self) -> Result<Vec<i32>> {
        self.decoder.send_eof().context("Failed to send EOF")?;

        let mut samples = Vec::new();
        let mut decoded_frame = Audio::empty();
        while self.decoder.receive_frame(&mut decoded_frame).is_ok() {
            samples.extend(extract_pcm_samples_i32(&decoded_frame)?);
        }

        Ok(samples)
    }

}

fn sbc_frame_length(header4: &[u8]) -> Option<usize> {
    // header4 must contain: sync (0), info (1), bitpool (2), crc (3)
    if header4.len() < 4 || header4[0] != 0x9C {
        return None;
    }

    let info = header4[1];
    let blocks = match (info >> 4) & 0x03 {
        0 => 4,
        1 => 8,
        2 => 12,
        3 => 16,
        _ => return None,
    };

    let channel_mode = (info >> 2) & 0x03;
    let channels = if channel_mode == 0 { 1 } else { 2 };

    let subbands = if (info & 0x01) == 0 { 4 } else { 8 };
    let bitpool = header4[2] as usize;

    let joint = if channel_mode == 3 { subbands } else { 0 };

    let audio_bits = match channel_mode {
        0 | 1 => blocks * bitpool * channels, // mono / dual channel
        2 => blocks * bitpool,                // stereo
        3 => blocks * bitpool + joint,        // joint stereo
        _ => return None,
    };

    let audio_bytes = (audio_bits + 7) / 8;
    let scale_bytes = (4 * subbands * channels) / 8;
    Some(4 + scale_bytes + audio_bytes)
}
