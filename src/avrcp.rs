/// AVRCP (Audio/Video Remote Control Profile) metadata handling
use dbus::arg::RefArg;
use log::{debug, info};
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct TrackMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track_number: Option<u32>,
    pub total_tracks: Option<u32>,
    pub genre: Option<String>,
    pub duration: Option<u32>, // in milliseconds
}

impl TrackMetadata {
    pub fn new() -> Self {
        Self::default()
    }

    /// Update metadata from D-Bus property map
    pub fn update_from_dbus(&mut self, properties: &HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>>) {
        for (key, value) in properties {
            match key.as_str() {
                "Title" => {
                    if let Some(title) = value.0.as_str() {
                        self.title = Some(title.to_string());
                        info!("Track title: {}", title);
                    } else if let Some(mut it) = value.0.as_iter() {
                        // Sometimes sent as an array; pick first string.
                        if let Some(s) = it.next().and_then(|v| v.as_str()) {
                            self.title = Some(s.to_string());
                            info!("Track title: {}", s);
                        }
                    }
                }
                "Artist" => {
                    if let Some(artist) = value.0.as_str() {
                        self.artist = Some(artist.to_string());
                        info!("Track artist: {}", artist);
                    } else if let Some(it) = value.0.as_iter() {
                        // Some implementations use an array of strings.
                        let artists: Vec<String> = it.filter_map(|v| v.as_str().map(|s| s.to_string())).collect();
                        if !artists.is_empty() {
                            let joined = artists.join(", ");
                            self.artist = Some(joined.clone());
                            info!("Track artist: {}", joined);
                        }
                    }
                }
                "Album" => {
                    if let Some(album) = value.0.as_str() {
                        self.album = Some(album.to_string());
                        debug!("Track album: {}", album);
                    } else if let Some(mut it) = value.0.as_iter() {
                        if let Some(s) = it.next().and_then(|v| v.as_str()) {
                            self.album = Some(s.to_string());
                            debug!("Track album: {}", s);
                        }
                    }
                }
                "TrackNumber" => {
                    if let Some(num) = value.0.as_u64() {
                        self.track_number = Some(num as u32);
                        debug!("Track number: {}", num);
                    }
                }
                "NumberOfTracks" => {
                    if let Some(total) = value.0.as_u64() {
                        self.total_tracks = Some(total as u32);
                        debug!("Total tracks: {}", total);
                    }
                }
                "Genre" => {
                    if let Some(genre) = value.0.as_str() {
                        self.genre = Some(genre.to_string());
                        debug!("Track genre: {}", genre);
                    } else if let Some(mut it) = value.0.as_iter() {
                        if let Some(s) = it.next().and_then(|v| v.as_str()) {
                            self.genre = Some(s.to_string());
                            debug!("Track genre: {}", s);
                        }
                    }
                }
                "Duration" => {
                    if let Some(duration) = value.0.as_u64() {
                        self.duration = Some(duration as u32);
                        debug!("Track duration: {}ms", duration);
                    }
                }
                _ => {
                    debug!("Unhandled metadata property: {}", key);
                }
            }
        }
    }

    /// Generate a filename from metadata
    pub fn to_filename(&self, fallback_prefix: &str) -> String {
        let mut parts = Vec::new();

        // Add track number if available
        if let Some(track_num) = self.track_number {
            parts.push(format!("{:02}", track_num));
        }

        // Add artist if available
        if let Some(ref artist) = self.artist {
            parts.push(sanitize_filename(artist));
        }

        // Add title if available
        if let Some(ref title) = self.title {
            parts.push(sanitize_filename(title));
        }

        // If we have parts, join them; otherwise use fallback
        if parts.is_empty() {
            format!("{}", fallback_prefix)
        } else {
            parts.join(" - ")
        }
    }

    /// Clear all metadata
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Sanitize a string to be safe for use as a filename
fn sanitize_filename(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("Track / Title"), "Track _ Title");
        assert_eq!(sanitize_filename("Track: Title"), "Track_ Title");
        assert_eq!(sanitize_filename("Normal Title"), "Normal Title");
    }

    #[test]
    fn test_to_filename() {
        let mut metadata = TrackMetadata::new();
        metadata.track_number = Some(5);
        metadata.artist = Some("Artist Name".to_string());
        metadata.title = Some("Song Title".to_string());

        assert_eq!(
            metadata.to_filename("recording"),
            "05 - Artist Name - Song Title"
        );
    }

    #[test]
    fn test_to_filename_fallback() {
        let metadata = TrackMetadata::new();
        assert_eq!(metadata.to_filename("recording"), "recording");
    }
}
