/// A2DP codec definitions and utilities
use anyhow::Result;

// A2DP Codec IDs
pub const A2DP_CODEC_SBC: u8 = 0x00;
pub const A2DP_CODEC_MPEG12: u8 = 0x01;
pub const A2DP_CODEC_MPEG24: u8 = 0x02;
pub const A2DP_CODEC_ATRAC: u8 = 0x03;

// Vendor codec marker (A2DP spec)
pub const A2DP_CODEC_VENDOR: u8 = 0xFF;

// Vendor codecs
//
// Upstream BlueZ/PulseAudio codec headers define:
// - aptX (classic): vendor_id=0x0000004F, codec_id=0x0001
// - aptX HD:        vendor_id=0x000000D7, codec_id=0x0024
//
// Phones are picky about these IDs; advertising the wrong vendor_id will
// usually cause the source to ignore the endpoint and fall back to SBC.
pub const A2DP_VENDOR_ID_APTX: u32 = 0x0000_004F;
pub const A2DP_CODEC_ID_APTX: u16 = 0x0001;

pub const A2DP_VENDOR_ID_APTX_HD: u32 = 0x0000_00D7;
pub const A2DP_CODEC_ID_APTX_HD: u16 = 0x0024;

// aptX / aptX HD bit masks (nibble fields)
pub const APTX_CHANNEL_MODE_MONO: u8 = 0x01;
pub const APTX_CHANNEL_MODE_STEREO: u8 = 0x02;

pub const APTX_SAMPLING_FREQ_44100: u8 = 0x02;
pub const APTX_SAMPLING_FREQ_48000: u8 = 0x01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum A2dpCodecKind {
    Sbc,
    AptxHd,
}

impl A2dpCodecKind {
    pub fn name(&self) -> &'static str {
        match self {
            A2dpCodecKind::Sbc => "sbc",
            A2dpCodecKind::AptxHd => "aptx_hd",
        }
    }
}

// SBC capabilities bit layout (A2DP spec / BlueZ):
//
// Byte 0:
//   bits 7-4 sampling frequency (0x80/0x40/0x20/0x10)
//   bits 3-0 channel mode       (0x08/0x04/0x02/0x01)
// Byte 1:
//   bits 7-4 block length       (0x80/0x40/0x20/0x10)
//   bits 3-2 subbands           (0x08/0x04)
//   bits 1-0 allocation method  (0x02/0x01)

// Sampling Frequency
pub const SBC_SAMPLING_FREQ_16000: u8 = 0x80;
pub const SBC_SAMPLING_FREQ_32000: u8 = 0x40;
pub const SBC_SAMPLING_FREQ_44100: u8 = 0x20;
pub const SBC_SAMPLING_FREQ_48000: u8 = 0x10;

// Channel Mode
pub const SBC_CHANNEL_MODE_MONO: u8 = 0x08;
pub const SBC_CHANNEL_MODE_DUAL_CHANNEL: u8 = 0x04;
pub const SBC_CHANNEL_MODE_STEREO: u8 = 0x02;
pub const SBC_CHANNEL_MODE_JOINT_STEREO: u8 = 0x01;

// Block Length
pub const SBC_BLOCK_LENGTH_4: u8 = 0x80;
pub const SBC_BLOCK_LENGTH_8: u8 = 0x40;
pub const SBC_BLOCK_LENGTH_12: u8 = 0x20;
pub const SBC_BLOCK_LENGTH_16: u8 = 0x10;

// Subbands
pub const SBC_SUBBANDS_4: u8 = 0x08;
pub const SBC_SUBBANDS_8: u8 = 0x04;

// Allocation Method
pub const SBC_ALLOCATION_SNR: u8 = 0x02;
pub const SBC_ALLOCATION_LOUDNESS: u8 = 0x01;

#[derive(Debug, Clone)]
pub struct SbcConfiguration {
    pub sampling_frequency: u32,
    pub channel_mode: ChannelMode,
    pub block_length: u8,
    pub subbands: u8,
    pub allocation_method: AllocationMethod,
    pub min_bitpool: u8,
    pub max_bitpool: u8,
}

#[derive(Debug, Clone, Copy)]
pub enum ChannelMode {
    Mono,
    DualChannel,
    Stereo,
    JointStereo,
}

#[derive(Debug, Clone, Copy)]
pub enum AllocationMethod {
    SNR,
    Loudness,
}

impl SbcConfiguration {
    /// Parse SBC capabilities from A2DP capabilities array
    pub fn from_capabilities(caps: &[u8]) -> Result<Self> {
        Self::from_capabilities_with_preferred(caps, None)
    }

    /// Parse SBC capabilities from A2DP capabilities array, preferring a specific sample rate when possible.
    pub fn from_capabilities_with_preferred(caps: &[u8], preferred_sample_rate: Option<u32>) -> Result<Self> {
        if caps.len() < 4 {
            anyhow::bail!("Invalid SBC capabilities length");
        }

        let preferred_bit = match preferred_sample_rate {
            Some(48_000) => Some(SBC_SAMPLING_FREQ_48000),
            Some(44_100) => Some(SBC_SAMPLING_FREQ_44100),
            Some(32_000) => Some(SBC_SAMPLING_FREQ_32000),
            Some(16_000) => Some(SBC_SAMPLING_FREQ_16000),
            _ => None,
        };

        // Parse sampling frequency (prefer requested rate, else highest quality)
        let sampling_frequency = if let Some(bit) = preferred_bit {
            if caps[0] & bit != 0 {
                match bit {
                    SBC_SAMPLING_FREQ_48000 => 48_000,
                    SBC_SAMPLING_FREQ_44100 => 44_100,
                    SBC_SAMPLING_FREQ_32000 => 32_000,
                    SBC_SAMPLING_FREQ_16000 => 16_000,
                    _ => unreachable!(),
                }
            } else if caps[0] & SBC_SAMPLING_FREQ_48000 != 0 {
                48_000
            } else if caps[0] & SBC_SAMPLING_FREQ_44100 != 0 {
                44_100
            } else if caps[0] & SBC_SAMPLING_FREQ_32000 != 0 {
                32_000
            } else if caps[0] & SBC_SAMPLING_FREQ_16000 != 0 {
                16_000
            } else {
                anyhow::bail!("No valid sampling frequency in capabilities");
            }
        } else if caps[0] & SBC_SAMPLING_FREQ_48000 != 0 {
            48_000
        } else if caps[0] & SBC_SAMPLING_FREQ_44100 != 0 {
            44_100
        } else if caps[0] & SBC_SAMPLING_FREQ_32000 != 0 {
            32_000
        } else if caps[0] & SBC_SAMPLING_FREQ_16000 != 0 {
            16_000
        } else {
            anyhow::bail!("No valid sampling frequency in capabilities");
        };

        // Parse channel mode (prefer joint stereo)
        let channel_mode = if caps[0] & SBC_CHANNEL_MODE_JOINT_STEREO != 0 {
            ChannelMode::JointStereo
        } else if caps[0] & SBC_CHANNEL_MODE_STEREO != 0 {
            ChannelMode::Stereo
        } else if caps[0] & SBC_CHANNEL_MODE_DUAL_CHANNEL != 0 {
            ChannelMode::DualChannel
        } else if caps[0] & SBC_CHANNEL_MODE_MONO != 0 {
            ChannelMode::Mono
        } else {
            anyhow::bail!("No valid channel mode in capabilities");
        };

        // Parse block length (prefer 16)
        let block_length = if caps[1] & SBC_BLOCK_LENGTH_16 != 0 {
            16
        } else if caps[1] & SBC_BLOCK_LENGTH_12 != 0 {
            12
        } else if caps[1] & SBC_BLOCK_LENGTH_8 != 0 {
            8
        } else if caps[1] & SBC_BLOCK_LENGTH_4 != 0 {
            4
        } else {
            anyhow::bail!("No valid block length in capabilities");
        };

        // Parse subbands (prefer 8)
        let subbands = if caps[1] & SBC_SUBBANDS_8 != 0 {
            8
        } else if caps[1] & SBC_SUBBANDS_4 != 0 {
            4
        } else {
            anyhow::bail!("No valid subbands in capabilities");
        };

        // Parse allocation method (prefer loudness)
        let allocation_method = if caps[1] & SBC_ALLOCATION_LOUDNESS != 0 {
            AllocationMethod::Loudness
        } else if caps[1] & SBC_ALLOCATION_SNR != 0 {
            AllocationMethod::SNR
        } else {
            anyhow::bail!("No valid allocation method in capabilities");
        };

        let min_bitpool = caps[2];
        let max_bitpool = caps[3];

        Ok(SbcConfiguration {
            sampling_frequency,
            channel_mode,
            block_length,
            subbands,
            allocation_method,
            min_bitpool,
            max_bitpool,
        })
    }

    /// Convert configuration to capabilities array for A2DP
    pub fn to_capabilities(&self) -> Vec<u8> {
        let mut caps = vec![0u8; 4];

        // Set sampling frequency
        caps[0] |= match self.sampling_frequency {
            16000 => SBC_SAMPLING_FREQ_16000,
            32000 => SBC_SAMPLING_FREQ_32000,
            44100 => SBC_SAMPLING_FREQ_44100,
            48000 => SBC_SAMPLING_FREQ_48000,
            _ => SBC_SAMPLING_FREQ_44100,
        };

        // Set channel mode
        caps[0] |= match self.channel_mode {
            ChannelMode::Mono => SBC_CHANNEL_MODE_MONO,
            ChannelMode::DualChannel => SBC_CHANNEL_MODE_DUAL_CHANNEL,
            ChannelMode::Stereo => SBC_CHANNEL_MODE_STEREO,
            ChannelMode::JointStereo => SBC_CHANNEL_MODE_JOINT_STEREO,
        };

        // Set block length
        caps[1] |= match self.block_length {
            4 => SBC_BLOCK_LENGTH_4,
            8 => SBC_BLOCK_LENGTH_8,
            12 => SBC_BLOCK_LENGTH_12,
            16 => SBC_BLOCK_LENGTH_16,
            _ => SBC_BLOCK_LENGTH_16,
        };

        // Set subbands
        caps[1] |= match self.subbands {
            4 => SBC_SUBBANDS_4,
            8 => SBC_SUBBANDS_8,
            _ => SBC_SUBBANDS_8,
        };

        // Set allocation method
        caps[1] |= match self.allocation_method {
            AllocationMethod::SNR => SBC_ALLOCATION_SNR,
            AllocationMethod::Loudness => SBC_ALLOCATION_LOUDNESS,
        };

        caps[2] = self.min_bitpool;
        caps[3] = self.max_bitpool;

        caps
    }

    /// Get default high-quality SBC capabilities for sink
    pub fn default_sink_capabilities() -> Vec<u8> {
        vec![
            // Support all sampling frequencies and channel modes
            SBC_SAMPLING_FREQ_16000
                | SBC_SAMPLING_FREQ_32000
                | SBC_SAMPLING_FREQ_44100
                | SBC_SAMPLING_FREQ_48000
                | SBC_CHANNEL_MODE_MONO
                | SBC_CHANNEL_MODE_DUAL_CHANNEL
                | SBC_CHANNEL_MODE_STEREO
                | SBC_CHANNEL_MODE_JOINT_STEREO,
            // Support all block lengths, subbands, and allocation methods
            SBC_BLOCK_LENGTH_4
                | SBC_BLOCK_LENGTH_8
                | SBC_BLOCK_LENGTH_12
                | SBC_BLOCK_LENGTH_16
                | SBC_SUBBANDS_4
                | SBC_SUBBANDS_8
                | SBC_ALLOCATION_SNR
                | SBC_ALLOCATION_LOUDNESS,
            2,   // Min bitpool
            53,  // Max bitpool (standard SBC maximum)
        ]
    }

    /// Default sink capabilities, optionally constraining the advertised sampling frequency to a single preferred rate.
    ///
    /// This is the most reliable way to "ask the source" for a specific rate, since many sources will choose 48kHz
    /// whenever it is present in the capability bitmask.
    pub fn default_sink_capabilities_with_preferred(preferred_sample_rate: Option<u32>) -> Vec<u8> {
        let mut caps = Self::default_sink_capabilities();
        if caps.is_empty() {
            return caps;
        }

        let preferred_bit = match preferred_sample_rate {
            Some(48_000) => Some(SBC_SAMPLING_FREQ_48000),
            Some(44_100) => Some(SBC_SAMPLING_FREQ_44100),
            Some(32_000) => Some(SBC_SAMPLING_FREQ_32000),
            Some(16_000) => Some(SBC_SAMPLING_FREQ_16000),
            _ => None,
        };

        if let Some(bit) = preferred_bit {
            // Keep channel mode bits (low nibble), replace frequency bits (high nibble).
            caps[0] = (caps[0] & 0x0F) | bit;
        }

        caps
    }

    pub fn channels(&self) -> u16 {
        match self.channel_mode {
            ChannelMode::Mono => 1,
            _ => 2,
        }
    }

    pub fn aptx_hd_sink_capabilities() -> Vec<u8> {
        // Upstream struct layout (little endian):
        //   a2dp_vendor_codec_t (6 bytes: vendor_id LE + codec_id LE)
        //   a2dp_aptx_t byte: channel_mode (low nibble) + frequency (high nibble)
        //   4 bytes reserved
        // Total: 11 bytes.
        let mut caps = Vec::with_capacity(11);
        caps.extend_from_slice(&A2DP_VENDOR_ID_APTX_HD.to_le_bytes());
        caps.extend_from_slice(&A2DP_CODEC_ID_APTX_HD.to_le_bytes());

        // Advertise stereo + 44.1/48kHz.
        let frequency = APTX_SAMPLING_FREQ_44100 | APTX_SAMPLING_FREQ_48000;
        let channel_mode = APTX_CHANNEL_MODE_STEREO;
        caps.push((frequency << 4) | (channel_mode & 0x0F));

        // Reserved bytes
        caps.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        caps
    }

    pub fn aptx_hd_sink_capabilities_with_preferred(preferred_sample_rate: Option<u32>) -> Vec<u8> {
        // Only 44.1/48kHz are defined for this codec blob here.
        let frequency = match preferred_sample_rate {
            Some(48_000) => APTX_SAMPLING_FREQ_48000,
            Some(44_100) => APTX_SAMPLING_FREQ_44100,
            _ => APTX_SAMPLING_FREQ_44100 | APTX_SAMPLING_FREQ_48000,
        };

        let mut caps = Vec::with_capacity(11);
        caps.extend_from_slice(&A2DP_VENDOR_ID_APTX_HD.to_le_bytes());
        caps.extend_from_slice(&A2DP_CODEC_ID_APTX_HD.to_le_bytes());

        let channel_mode = APTX_CHANNEL_MODE_STEREO;
        caps.push((frequency << 4) | (channel_mode & 0x0F));
        caps.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        caps
    }
}
