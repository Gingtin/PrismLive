//! Streaming M3U/M3U8 playlist parser and lightweight XMLTV EPG indexer.

pub mod epg;
pub mod m3u;

pub use epg::{parse_xmltv, EpgIndex, EpgProgramme};
pub use m3u::{filter_channels, parse_m3u, parse_m3u_playlist, IptvChannel, ParsedM3uPlaylist};
