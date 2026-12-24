use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(target_family = "unix")]
extern crate libc;

use base64::engine::general_purpose::STANDARD as Base64;
use base64::Engine;
use log::debug;

use crate::index::{Column, Line, Point};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    TransmitAndDisplay,
    Transmit,
    Query,
    Put,
    Delete,
    Frame,
    Animate,
    Compose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Rgba,         // 32
    Rgb,          // 24
    Png,          // 100
    Indexed,      // 8
    IndexedAlpha, // 16
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medium {
    Direct,
    File,
    TempFile,
    SharedMemory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    Zlib,
    Unsupported,
}

/// Decoded, premultiplied RGBA image payload ready to store and upload to OpenGL.
#[derive(Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct GraphicsCommand {
    pub action: Option<Action>,
    pub delete_action: Option<char>,
    pub id: u32,
    pub placement_id: u32,
    pub format: Option<Format>,
    pub medium: Option<Medium>,
    pub width: u32,
    pub height: u32,
    pub columns: u16,
    pub lines: u16,
    pub x_offset: u32,
    pub y_offset: u32,
    pub cell_x_offset: u16,
    pub cell_y_offset: u16,
    pub bg_color: u32,         // raw Y= (32-bit RGBA background color for a=f)
    pub z_index: i32,
    pub more: bool,
    pub quiet: u8,
    pub cursor_movement: bool, // true = do not move cursor (C=1)
    pub unicode_placement: bool, // U=1 for unicode placeholder mode
    pub transient: bool,       // N=1 transient usage hint
    pub data_sz: u32,          // S= total size hint (used with t=s)
    pub data_offset: u32,      // O= offset into file/shm
    pub image_number: u32,     // I= number of images for d=n/N
    pub src_width: u32,        // w= crop width
    pub src_height: u32,       // h= crop height
    pub parent_image_id: u32,  // P= parent image id for relative placement
    pub parent_placement_id: u32, // Q= parent placement id for relative placement
    pub rel_h: i32,            // H= horizontal offset in cells from parent
    pub rel_v: i32,            // V= vertical offset in cells from parent
    pub compression: Option<Compression>, // o= compression (only "z" supported)
    pub query_action: Option<char>,       // e= feature query target action
    pub query_keys: Vec<(String, String)>, // non-empty only for e= feature queries
    pub payload: Vec<u8>,
}

impl GraphicsCommand {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let semicolon = bytes.iter().position(|&b| b == b';');
        let (control, payload) = match semicolon {
            Some(idx) => (&bytes[..idx], &bytes[idx + 1..]),
            None => (bytes, &[][..]),
        };

        let mut cmd = GraphicsCommand {
            action: None,
            delete_action: None,
            id: 0,
            placement_id: 0,
            format: None,
            medium: None,
            width: 0,
            height: 0,
            columns: 0,
            lines: 0,
            x_offset: 0,
            y_offset: 0,
            cell_x_offset: 0,
            cell_y_offset: 0,
            bg_color: 0,
            z_index: 0,
            more: false,
            quiet: 0,
            cursor_movement: false,
            unicode_placement: false,
            transient: false,
            data_sz: 0,
            data_offset: 0,
            image_number: 0,
            src_width: 0,
            src_height: 0,
            parent_image_id: 0,
            parent_placement_id: 0,
            rel_h: 0,
            rel_v: 0,
            compression: None,
            query_action: None,
            query_keys: Vec::new(),
            payload: payload.to_vec(),
        };

        if !control.is_empty() {
            let control_str = std::str::from_utf8(control).ok()?;
            let collect_query = control_str.split(',').any(|p| p.trim_start().starts_with("e="));
            for part in control_str.split(',') {
                if part.is_empty() {
                    continue;
                }
                let mut kv = part.splitn(2, '=');
                let key = kv.next()?.trim();
                let val = kv.next().unwrap_or("").trim();

                if collect_query && key != "a" && key != "e" && key != "i" && key != "I" {
                    cmd.query_keys.push((key.to_string(), val.to_string()));
                }

                match key {
                    "a" => {
                        cmd.action = match val {
                            // Kitty: lowercase `t` only transmits; `T` also displays it.
                            "t" => Some(Action::Transmit),
                            "T" => Some(Action::TransmitAndDisplay),
                            "q" => Some(Action::Query),
                            "p" => Some(Action::Put),
                            "d" => Some(Action::Delete),
                            "f" => Some(Action::Frame),
                            "a" => Some(Action::Animate),
                            "c" => Some(Action::Compose),
                            _ => Some(Action::Transmit),
                        };
                    },
                    "d" => {
                        cmd.delete_action = val.chars().next();
                    },
                    "i" => cmd.id = val.parse().unwrap_or(0),
                    "p" => cmd.placement_id = val.parse().unwrap_or(0),
                    "f" => {
                        cmd.format = match val.parse::<u32>().unwrap_or(32) {
                            8 => Some(Format::Indexed),
                            16 => Some(Format::IndexedAlpha),
                            24 => Some(Format::Rgb),
                            100 => Some(Format::Png),
                            _ => Some(Format::Rgba),
                        };
                    },
                    "t" => {
                        cmd.medium = match val {
                            "f" => Some(Medium::File),
                            "t" => Some(Medium::TempFile),
                            "s" => Some(Medium::SharedMemory),
                            _ => Some(Medium::Direct),
                        };
                    },
                    "s" => cmd.width = val.parse().unwrap_or(0),
                    "v" => cmd.height = val.parse().unwrap_or(0),
                    "w" => cmd.src_width = val.parse().unwrap_or(0),
                    "h" => cmd.src_height = val.parse().unwrap_or(0),
                    "P" => cmd.parent_image_id = val.parse().unwrap_or(0),
                    "Q" => cmd.parent_placement_id = val.parse().unwrap_or(0),
                    "H" => cmd.rel_h = val.parse().unwrap_or(0),
                    "V" => cmd.rel_v = val.parse().unwrap_or(0),
                    "S" => cmd.data_sz = val.parse().unwrap_or(0),
                    "O" => cmd.data_offset = val.parse().unwrap_or(0),
                    "I" => cmd.image_number = val.parse().unwrap_or(0),
                    "c" => cmd.columns = val.parse().unwrap_or(0),
                    "r" => cmd.lines = val.parse().unwrap_or(0),
                    "x" => cmd.x_offset = val.parse().unwrap_or(0),
                    "y" => cmd.y_offset = val.parse().unwrap_or(0),
                    "X" => cmd.cell_x_offset = val.parse().unwrap_or(0),
                    "Y" => {
                        let raw: u32 = val.parse().unwrap_or(0);
                        cmd.bg_color = raw;
                        cmd.cell_y_offset = raw.min(u16::MAX as u32) as u16;
                    },
                    "N" => cmd.transient = val == "1",
                    "z" => cmd.z_index = val.parse().unwrap_or(0),
                    "m" => cmd.more = val == "1",
                    "q" => cmd.quiet = val.parse().unwrap_or(0),
                    "C" => cmd.cursor_movement = val == "1",
                    "U" => cmd.unicode_placement = val == "1",
                    "o" => {
                        cmd.compression = match val {
                            "" => None,
                            "z" => Some(Compression::Zlib),
                            _ => Some(Compression::Unsupported),
                        };
                    },
                    "e" => cmd.query_action = val.chars().next(),
                    _ => {},
                }
            }
        }

        Some(cmd)
    }
}

/// Extra animation frame for a `StoredImage` (root image is frame 1).
#[derive(Clone, Debug)]
pub struct AnimationFrame {
    pub number: u32,
    pub pixels: Arc<[u8]>,
    pub gap_ms: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnimationPlayback {
    #[default]
    Stopped,
    Loading,
    Running,
}

/// Decoded image stored in memory.
#[derive(Clone, Debug)]
pub struct StoredImage {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<[u8]>,
    pub version: u64,
    pub transient: bool,
    pub root_gap_ms: i32,
    pub frames: Vec<AnimationFrame>,
    pub next_frame_number: u32,
    pub playback: AnimationPlayback,
    pub current_frame_idx: usize,
    pub loops_remaining: Option<u32>,
    pub next_frame_at: Option<Instant>,
}

impl StoredImage {
    pub fn frame_count(&self) -> usize {
        1 + self.frames.len()
    }

    pub fn active_pixels(&self) -> &Arc<[u8]> {
        if self.current_frame_idx == 0 {
            &self.pixels
        } else {
            self.frames
                .get(self.current_frame_idx - 1)
                .map_or(&self.pixels, |f| &f.pixels)
        }
    }

    pub fn total_bytes(&self) -> usize {
        self.pixels.len() + self.frames.iter().map(|f| f.pixels.len()).sum::<usize>()
    }

    fn frame_gap_ms(&self, idx: usize) -> i32 {
        let raw = if idx == 0 {
            self.root_gap_ms
        } else {
            self.frames.get(idx - 1).map_or(0, |f| f.gap_ms)
        };
        if raw < 0 {
            0
        } else if raw == 0 {
            40
        } else {
            raw
        }
    }

    fn frame_index_by_number(&self, number: u32) -> Option<usize> {
        if number == 1 {
            Some(0)
        } else {
            self.frames.iter().position(|f| f.number == number).map(|i| i + 1)
        }
    }

    fn frame_pixels(&self, idx: usize) -> Option<&[u8]> {
        if idx == 0 {
            Some(&self.pixels)
        } else {
            self.frames.get(idx - 1).map(|f| f.pixels.as_ref())
        }
    }
}

/// Visible or placed instance of an image anchored to terminal grid line/column.
#[derive(Clone, Debug)]
pub struct ImagePlacement {
    pub image_id: u32,
    pub placement_id: u32,
    pub line: Line,
    pub column: Column,
    pub columns: usize,
    pub lines: usize,
    pub z_index: i32,
    pub src_x: u32,
    pub src_y: u32,
    pub src_w: u32,
    pub src_h: u32,
    pub cell_x_offset: u16,
    pub cell_y_offset: u16,
    pub parent_image_id: u32,
    pub parent_placement_id: u32,
    pub rel_h: i32,
    pub rel_v: i32,
}

/// Active 256-entry RGB palette used for Kitty 0.50 indexed color formats (`f=8`/`f=16`).
/// Indices `0..=247` map to ANSI/cube/grayscale colors; `248..=255` map to special theme slots:
/// bg (248), fg (249), selection bg (250), selection fg (251), cursor (252), cursor text (253),
/// URL highlight (254), reserved (255).
pub type GraphicsPalette = [[u8; 3]; 256];

/// Build the default xterm 256-color fallback palette for `f=8`/`f=16`.
pub fn default_graphics_palette() -> GraphicsPalette {
    let mut palette = [[0u8; 3]; 256];
    let mut i = 0;
    while i < 256 {
        palette[i] = palette_rgb(i as u8);
        i += 1;
    }
    palette
}

/// Maximum supported depth for chained relative placements (`P`/`Q`/`H`/`V`).
pub const MAX_RELATIVE_PLACEMENT_DEPTH: usize = 8;

/// Return freed heap pages to the OS on glibc systems after large image removals.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_heap() {
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn trim_heap() {}

/// Whether a placement overlaps the visible viewport for the current scroll offset.
pub fn placement_visible(
    placement: &ImagePlacement,
    display_offset: usize,
    screen_lines: usize,
) -> bool {
    let top = placement.line.0 as i64 + display_offset as i64;
    let bottom = top + placement.lines as i64;
    top < screen_lines as i64 && bottom > 0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtualPlacement {
    pub columns: usize,
    pub lines: usize,
    pub z_index: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceholderTile {
    pub point: Point<usize>,
    pub image_id: u32,
    pub placement_id: u32,
    pub row: usize,
    pub col: usize,
}

pub const MAX_GRAPHICS_PAYLOAD_SIZE: usize = 128 * 1024 * 1024; // 128 MB
pub const MAX_STORED_IMAGE_BYTES: usize = 64 * 1024 * 1024; // default stored image memory cap

/// State tracking images, placements, and chunked transfer buffers.
#[derive(Default, Debug, Clone)]
pub struct GraphicsState {
    images: HashMap<u32, StoredImage>,
    placements: Vec<ImagePlacement>,
    virtual_placements: HashMap<(u32, u32), VirtualPlacement>,
    chunk_buffer: Option<GraphicsCommand>,
    next_auto_id: u32,
    next_image_version: u64,
    total_pixels_bytes: usize,
    display_offset: usize,
    screen_lines: usize,
    memory_limit: usize,
    generation: u64,
    palette: Option<Arc<GraphicsPalette>>,
}

impl GraphicsState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Update the viewport geometry used by delete commands.
    pub fn set_viewport(&mut self, display_offset: usize, screen_lines: usize) {
        self.display_offset = display_offset;
        self.screen_lines = screen_lines;
    }

    /// Set the maximum stored image memory in bytes.
    pub fn set_memory_limit(&mut self, limit: usize) {
        self.memory_limit = limit;
    }

    /// Set the active theme palette used when decoding `f=8`/`f=16` indexed images.
    pub fn set_palette(&mut self, palette: Arc<GraphicsPalette>) {
        self.palette = Some(palette);
    }

    /// Return the configured theme palette, if one has been provided.
    pub fn palette(&self) -> Option<&Arc<GraphicsPalette>> {
        self.palette.as_ref()
    }

    pub(crate) fn memory_limit(&self) -> usize {
        if self.memory_limit == 0 {
            MAX_STORED_IMAGE_BYTES
        } else {
            self.memory_limit
        }
    }

    pub fn images(&self) -> &HashMap<u32, StoredImage> {
        &self.images
    }

    pub fn placements(&self) -> &[ImagePlacement] {
        &self.placements
    }

    pub fn placements_mut(&mut self) -> &mut Vec<ImagePlacement> {
        &mut self.placements
    }

    pub fn virtual_placements(&self) -> &HashMap<(u32, u32), VirtualPlacement> {
        &self.virtual_placements
    }

    /// Look up a virtual placement by image id and placement id.
    /// A zero placement id may match any placement of that image.
    pub fn virtual_placement(&self, image_id: u32, placement_id: u32) -> Option<&VirtualPlacement> {
        if placement_id != 0 {
            self.virtual_placements.get(&(image_id, placement_id))
        } else {
            self.virtual_placements
                .iter()
                .filter(|&(&(id, _), _)| id == image_id)
                .min_by_key(|&(&(_, pid), _)| pid)
                .map(|(_, v)| v)
        }
    }

    /// Scroll placements up when the grid scrolls up.
    pub fn scroll_up(&mut self, origin: Line, end: Line, lines: usize, full_screen: bool) {
        if lines == 0 {
            return;
        }
        let shift = lines.min(i32::MAX as usize) as i32;
        if full_screen {
            for placement in &mut self.placements {
                if placement.parent_image_id == 0 {
                    placement.line = Line(placement.line.0.saturating_sub(shift));
                }
            }
            // Keep placements that haven't scrolled infinitely far into history (-50,000 lines).
            self.placements.retain(|p| p.parent_image_id != 0 || p.line.0 > -50000);
        } else {
            let (origin, end) = (origin.0, end.0);
            for placement in &mut self.placements {
                if placement.parent_image_id != 0 {
                    continue;
                }
                let p_end =
                    placement.line.0.saturating_add(placement.lines.min(i32::MAX as usize) as i32);
                if placement.line.0 >= origin && p_end <= end {
                    placement.line = Line(placement.line.0.saturating_sub(shift));
                }
            }
        }
        self.prune_orphaned_children();
        self.resolve_relative_placements();
    }

    /// Scroll placements down when the grid scrolls down.
    pub fn scroll_down(&mut self, origin: Line, end: Line, lines: usize, full_screen: bool) {
        if lines == 0 {
            return;
        }
        let shift = lines.min(i32::MAX as usize) as i32;
        if full_screen {
            for placement in &mut self.placements {
                if placement.parent_image_id == 0 {
                    placement.line = Line(placement.line.0.saturating_add(shift));
                }
            }
        } else {
            let (origin, end) = (origin.0, end.0);
            for placement in &mut self.placements {
                if placement.parent_image_id != 0 {
                    continue;
                }
                let p_end =
                    placement.line.0.saturating_add(placement.lines.min(i32::MAX as usize) as i32);
                if placement.line.0 >= origin && p_end <= end {
                    placement.line = Line(placement.line.0.saturating_add(shift));
                }
            }
        }
        self.resolve_relative_placements();
    }

    /// Clear all images, placements and partial uploads (screen clear/reset/alt screen).
    pub fn clear(&mut self) {
        let had_images = self.total_pixels_bytes > 0;
        self.images.clear();
        self.placements.clear();
        self.virtual_placements.clear();
        self.chunk_buffer = None;
        self.total_pixels_bytes = 0;
        self.generation = self.generation.wrapping_add(1);
        if had_images {
            trim_heap();
        }
    }

    /// Whether no images, placements, virtual placements, or chunk buffers are stored.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
            && self.placements.is_empty()
            && self.virtual_placements.is_empty()
            && self.chunk_buffer.is_none()
    }

    /// Monotonic counter incremented whenever `clear()` discards graphics state.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Remove placements of `image_id`, or only the one with `placement_id` when nonzero.
    /// Returns image IDs of any relative child placements that were cascade-deleted.
    fn drop_placements(&mut self, image_id: u32, placement_id: u32) -> Vec<u32> {
        self.placements.retain(|p| {
            !(p.image_id == image_id && (placement_id == 0 || p.placement_id == placement_id))
        });
        self.prune_orphaned_children()
    }

    fn remove_virtual_placements(&mut self, image_id: u32, placement_id: u32) -> Vec<u32> {
        if placement_id == 0 {
            self.virtual_placements.retain(|&(id, _), _| id != image_id);
        } else {
            self.virtual_placements.remove(&(image_id, placement_id));
        }
        self.prune_orphaned_children()
    }

    /// Remove relative child placements whose parent placement no longer exists.
    /// Returns the image IDs of the removed child placements.
    fn prune_orphaned_children(&mut self) -> Vec<u32> {
        let mut removed_ids = Vec::new();
        loop {
            let mut to_remove: Vec<usize> = Vec::new();
            for (idx, p) in self.placements.iter().enumerate() {
                if p.parent_image_id == 0 {
                    continue;
                }
                let has_direct_parent = self.placements.iter().any(|cand| {
                    cand.image_id == p.parent_image_id
                        && cand.placement_id == p.parent_placement_id
                });
                let has_virtual_parent =
                    self.virtual_placement(p.parent_image_id, p.parent_placement_id).is_some();
                if !has_direct_parent && !has_virtual_parent {
                    to_remove.push(idx);
                }
            }
            if to_remove.is_empty() {
                break;
            }
            for idx in to_remove.into_iter().rev() {
                removed_ids.push(self.placements.swap_remove(idx).image_id);
            }
        }
        removed_ids
    }

    /// Validate a relative placement (`P`/`Q`) against existing placements, cycles, and depth.
    fn validate_relative_parent(
        &self,
        image_id: u32,
        placement_id: u32,
        parent_image_id: u32,
        parent_placement_id: u32,
        unicode_placement: bool,
    ) -> Result<(), &'static str> {
        if unicode_placement {
            return Err("EINVAL: relative placement cannot be virtual");
        }
        if parent_image_id == image_id && parent_placement_id == placement_id {
            return Err("ECYCLE");
        }
        let mut cur_id = parent_image_id;
        let mut cur_pid = parent_placement_id;
        let mut depth = 1usize;
        let mut visited = [(0u32, 0u32); MAX_RELATIVE_PLACEMENT_DEPTH];
        let mut visited_len = 0usize;

        loop {
            if placement_id != 0 && cur_id == image_id && cur_pid == placement_id {
                return Err("ECYCLE");
            }
            if visited[..visited_len].contains(&(cur_id, cur_pid)) {
                return Err("ECYCLE");
            }
            if depth > MAX_RELATIVE_PLACEMENT_DEPTH {
                return Err("ETOODEEP");
            }
            visited[visited_len] = (cur_id, cur_pid);
            visited_len += 1;

            if let Some(parent) = self
                .placements
                .iter()
                .find(|p| p.image_id == cur_id && p.placement_id == cur_pid)
            {
                if parent.parent_image_id == 0 {
                    return Ok(());
                }
                cur_id = parent.parent_image_id;
                cur_pid = parent.parent_placement_id;
                depth += 1;
            } else if self.virtual_placement(cur_id, cur_pid).is_some() {
                return Ok(());
            } else {
                return Err("ENOPARENT");
            }
        }
    }

    /// Recompute cached `(line, column)` of direct-parent relative placements.
    fn resolve_relative_placements(&mut self) {
        for _ in 0..=MAX_RELATIVE_PLACEMENT_DEPTH {
            let mut changed = false;
            for i in 0..self.placements.len() {
                let (pid, ppid, rel_h, rel_v) = {
                    let p = &self.placements[i];
                    (p.parent_image_id, p.parent_placement_id, p.rel_h, p.rel_v)
                };
                if pid == 0 {
                    continue;
                }
                if let Some((pline, pcol)) = self
                    .placements
                    .iter()
                    .find(|cand| cand.image_id == pid && cand.placement_id == ppid)
                    .map(|cand| (cand.line.0, cand.column.0))
                {
                    let new_line = Line(pline.saturating_add(rel_v));
                    let new_col = Column((pcol as i32).saturating_add(rel_h).max(0) as usize);
                    let p = &mut self.placements[i];
                    if p.line != new_line || p.column != new_col {
                        p.line = new_line;
                        p.column = new_col;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Resolve a placement's top-left viewport cell `(viewport_line, viewport_col)`.
    /// Handles both direct-parent and virtual-placement-parent relative chains.
    pub fn placement_viewport_origin(
        &self,
        placement: &ImagePlacement,
        display_offset: usize,
        tiles: &[PlaceholderTile],
    ) -> Option<(i32, i32)> {
        if placement.parent_image_id == 0 {
            return Some((
                placement.line.0.saturating_add(display_offset as i32),
                placement.column.0 as i32,
            ));
        }

        let mut acc_h = placement.rel_h;
        let mut acc_v = placement.rel_v;
        let mut cur_id = placement.parent_image_id;
        let mut cur_pid = placement.parent_placement_id;
        let mut visited = [(0u32, 0u32); MAX_RELATIVE_PLACEMENT_DEPTH + 2];
        visited[0] = (placement.image_id, placement.placement_id);
        let mut visited_len = 1usize;

        for _ in 0..=MAX_RELATIVE_PLACEMENT_DEPTH {
            if visited[..visited_len].contains(&(cur_id, cur_pid)) {
                return None;
            }
            visited[visited_len] = (cur_id, cur_pid);
            visited_len += 1;

            if let Some(parent) = self
                .placements
                .iter()
                .find(|p| p.image_id == cur_id && p.placement_id == cur_pid)
            {
                if parent.parent_image_id == 0 {
                    return Some((
                        parent
                            .line
                            .0
                            .saturating_add(display_offset as i32)
                            .saturating_add(acc_v),
                        (parent.column.0 as i32).saturating_add(acc_h),
                    ));
                }
                acc_h = acc_h.saturating_add(parent.rel_h);
                acc_v = acc_v.saturating_add(parent.rel_v);
                cur_id = parent.parent_image_id;
                cur_pid = parent.parent_placement_id;
            } else {
                // Virtual placement parent: anchor relative to the top-left visible placeholder tile.
                let anchor = tiles
                    .iter()
                    .filter(|t| {
                        t.image_id == cur_id && (cur_pid == 0 || t.placement_id == cur_pid)
                    })
                    .min_by_key(|t| (t.row, t.col))?;
                let origin_line = (anchor.point.line as i32).saturating_sub(anchor.row as i32);
                let origin_col =
                    (anchor.point.column.0 as i32).saturating_sub(anchor.col as i32);
                return Some((origin_line.saturating_add(acc_v), origin_col.saturating_add(acc_h)));
            }
        }
        None
    }

    fn has_image_refs(&self, image_id: u32) -> bool {
        self.placements.iter().any(|p| p.image_id == image_id)
            || self.virtual_placements.keys().any(|&(id, _)| id == image_id)
    }

    fn free_image(&mut self, image_id: u32) {
        if let Some(removed) = self.images.remove(&image_id) {
            self.total_pixels_bytes =
                self.total_pixels_bytes.saturating_sub(removed.total_bytes());
        }
        self.virtual_placements.retain(|&(id, _), _| id != image_id);
    }

    /// Whether any stored image currently has a running multi-frame animation.
    pub fn has_running_animations(&self) -> bool {
        self.images
            .values()
            .any(|img| img.playback == AnimationPlayback::Running && img.frame_count() > 1)
    }

    /// Inspect running animations without mutating state.
    /// Returns `(needs_advance, soonest_wait)` so callers avoid cloning/damaging when no frame is due.
    pub fn animation_poll(&self, now: Instant) -> (bool, Option<Duration>) {
        let mut soonest: Option<Duration> = None;
        let mut needs_advance = false;
        for img in self.images.values() {
            if img.playback != AnimationPlayback::Running || img.frame_count() <= 1 {
                continue;
            }
            match img.next_frame_at {
                None => {
                    needs_advance = true;
                },
                Some(deadline) if now >= deadline => {
                    needs_advance = true;
                },
                Some(deadline) => {
                    let wait = deadline.saturating_duration_since(now);
                    soonest = Some(soonest.map_or(wait, |s| s.min(wait)));
                },
            }
        }
        (needs_advance, soonest)
    }

    /// Advance running animations whose deadline has elapsed. Returns the
    /// duration until the next frame transition, if any animation is running.
    pub fn advance_animations(&mut self, now: Instant) -> Option<Duration> {
        let mut soonest: Option<Duration> = None;
        for img in self.images.values_mut() {
            if img.playback != AnimationPlayback::Running || img.frame_count() <= 1 {
                continue;
            }
            let deadline = match img.next_frame_at {
                Some(t) => t,
                None => {
                    let gap = Duration::from_millis(img.frame_gap_ms(img.current_frame_idx) as u64);
                    let next = now + gap;
                    img.next_frame_at = Some(next);
                    soonest = Some(soonest.map_or(gap, |s| s.min(gap)));
                    continue;
                },
            };
            if now >= deadline {
                let next_idx = img.current_frame_idx + 1;
                if next_idx >= img.frame_count() {
                    match img.loops_remaining {
                        Some(0) => {
                            img.playback = AnimationPlayback::Stopped;
                            img.next_frame_at = None;
                            continue;
                        },
                        Some(n) => {
                            img.loops_remaining = Some(n - 1);
                            img.current_frame_idx = 0;
                        },
                        None => {
                            img.current_frame_idx = 0;
                        },
                    }
                } else {
                    img.current_frame_idx = next_idx;
                }
                self.next_image_version = self.next_image_version.wrapping_add(1);
                img.version = self.next_image_version;
                let gap = Duration::from_millis(img.frame_gap_ms(img.current_frame_idx) as u64);
                img.next_frame_at = Some(now + gap);
                soonest = Some(soonest.map_or(gap, |s| s.min(gap)));
            } else {
                let wait = deadline.saturating_duration_since(now);
                soonest = Some(soonest.map_or(wait, |s| s.min(wait)));
            }
        }
        soonest
    }

    fn evict_unreferenced_if_needed(&mut self, pinned_id: u32) {
        let memory_limit = self.memory_limit();
        if self.total_pixels_bytes <= memory_limit {
            return;
        }
        let bytes_before_evict = self.total_pixels_bytes;
        let mut unpinned: Vec<(u32, bool, u64)> = self
            .images
            .iter()
            .filter(|&(&id, _)| {
                id != pinned_id
                    && !self.placements.iter().any(|p| p.image_id == id)
                    && !self.virtual_placements.keys().any(|&(vid, _)| vid == id)
            })
            .map(|(&id, img)| (id, img.transient, img.version))
            .collect();
        // Evict transient unreferenced images first, then oldest by version.
        unpinned.sort_by_key(|&(_, transient, version)| (!transient, version));
        for (unpinned_id, _, _) in unpinned {
            if self.total_pixels_bytes <= memory_limit {
                break;
            }
            if let Some(removed) = self.images.remove(&unpinned_id) {
                self.total_pixels_bytes =
                    self.total_pixels_bytes.saturating_sub(removed.total_bytes());
            }
        }
        if bytes_before_evict.saturating_sub(self.total_pixels_bytes) >= 1024 * 1024 {
            trim_heap();
        }
    }

    fn free_image_if_unused(&mut self, image_id: u32) {
        if !self.has_image_refs(image_id) {
            self.free_image(image_id);
        }
    }

    fn free_unreferenced_images(&mut self) {
        let ids: Vec<u32> = self.images.keys().copied().collect();
        for id in ids {
            self.free_image_if_unused(id);
        }
    }

    fn delete_placements_where<F: Fn(&ImagePlacement) -> bool>(&mut self, pred: F, keep_data: bool) {
        self.placements.retain(|p| !pred(p));
        self.prune_orphaned_children();
        if !keep_data {
            self.free_unreferenced_images();
        }
    }

    /// Convert 1-based delete cell coordinates to a grid line for the current viewport.
    fn delete_cell_line(&self, y: u32) -> i32 {
        y.saturating_sub(1) as i32 - self.display_offset as i32
    }

    fn delete_cell_col(x: u32) -> usize {
        x.saturating_sub(1) as usize
    }

    fn placement_hits_cell(p: &ImagePlacement, line: i32, col: usize) -> bool {
        let p_bottom =
            p.line.0.saturating_add(p.lines.min(i32::MAX as usize) as i32);
        p.line.0 <= line
            && line < p_bottom
            && p.column.0 <= col
            && col < p.column.0.saturating_add(p.columns)
    }

    /// A new placement replaces the one with the same (image id, placement id), per kitty.
    fn push_placement(&mut self, placement: ImagePlacement) {
        if placement.placement_id != 0 {
            self.placements.retain(|p| {
                !(p.image_id == placement.image_id && p.placement_id == placement.placement_id)
            });
        }
        self.placements.push(placement);
        self.resolve_relative_placements();
    }

    /// Assemble chunked uploads (`m=1`). Returns `Ok(Some(cmd))` when a command
    /// is complete, `Ok(None)` when buffered waiting for more chunks, or
    /// `Err(reply)` when the chunk buffer exceeded `MAX_GRAPHICS_PAYLOAD_SIZE`.
    pub fn assemble_chunk(
        &mut self,
        cmd: GraphicsCommand,
    ) -> Result<Option<GraphicsCommand>, Option<String>> {
        if cmd.more {
            let current_len = self.chunk_buffer.as_ref().map_or(0, |buf| buf.payload.len());
            let total_len = current_len.saturating_add(cmd.payload.len());
            if total_len > MAX_GRAPHICS_PAYLOAD_SIZE {
                let id = self.chunk_buffer.as_ref().map_or(cmd.id, |buf| buf.id);
                let image_number =
                    self.chunk_buffer.as_ref().map_or(cmd.image_number, |buf| buf.image_number);
                self.chunk_buffer = None;
                let reply = if (id > 0 || image_number > 0) && cmd.quiet < 2 {
                    Some(format_response(id, image_number, "EINVAL: payload too large"))
                } else {
                    None
                };
                return Err(reply);
            }
            if let Some(buf) = &mut self.chunk_buffer {
                buf.payload.extend_from_slice(&cmd.payload);
            } else {
                self.chunk_buffer = Some(cmd);
            }
            return Ok(None);
        }

        let full_cmd = if let Some(mut buf) = self.chunk_buffer.take() {
            buf.payload.extend_from_slice(&cmd.payload);
            buf.more = false;
            buf
        } else {
            cmd
        };
        Ok(Some(full_cmd))
    }

    /// Process a parsed command. Returns an optional PTY response string and cursor advance.
    pub fn process_command(
        &mut self,
        cmd: GraphicsCommand,
        cursor: Point,
        cell_width: f32,
        cell_height: f32,
    ) -> (Option<String>, Option<(usize, usize, bool)>) {
        let full_cmd = match self.assemble_chunk(cmd) {
            Ok(Some(cmd)) => cmd,
            Ok(None) => return (None, None),
            Err(reply) => return (reply, None),
        };
        self.process_assembled_command(full_cmd, cursor, cell_width, cell_height)
    }

    /// Process a command whose chunked payload has already been assembled.
    pub fn process_assembled_command(
        &mut self,
        full_cmd: GraphicsCommand,
        cursor: Point,
        cell_width: f32,
        cell_height: f32,
    ) -> (Option<String>, Option<(usize, usize, bool)>) {
        let action = full_cmd.action.unwrap_or(Action::Transmit);

        match action {
            Action::Query => {
                if full_cmd.query_action.is_some() {
                    let response = feature_query_response(&full_cmd);
                    return (Some(response), None);
                }
                match decode_payload(&full_cmd, self.palette.as_deref()) {
                    Ok(_) => {
                        let reply = (full_cmd.quiet == 0)
                            .then(|| format_response(full_cmd.id, full_cmd.image_number, "OK"));
                        (reply, None)
                    },
                    Err(e) => {
                        let reply = (full_cmd.quiet < 2).then(|| {
                            format_response(
                                full_cmd.id,
                                full_cmd.image_number,
                                &format!("EINVAL: {e}"),
                            )
                        });
                        (reply, None)
                    },
                }
            },
            Action::Delete => {
                let bytes_before = self.total_pixels_bytes;
                // Any delete aborts an in-progress chunked upload.
                self.chunk_buffer = None;
                // Kitty keeps the image data on a lowercase selector so the client can
                // re-place it; only the uppercase form frees the pixels. Clients such as
                // OpenTUI delete each placement with `d=i,i=N,p=P` on every relayout.
                let keep_data = full_cmd.delete_action.is_some_and(|d| d.is_ascii_lowercase());
                if let Some(d) = full_cmd.delete_action {
                    match d {
                        'a' | 'A' => {
                            if self.screen_lines > 0 {
                                let offset = self.display_offset;
                                let lines = self.screen_lines;
                                self.delete_placements_where(
                                    |p| placement_visible(p, offset, lines),
                                    keep_data,
                                );
                            } else {
                                self.placements.clear();
                                if !keep_data {
                                    let ids: Vec<u32> = self.images.keys().copied().collect();
                                    for id in ids {
                                        self.free_image_if_unused(id);
                                    }
                                }
                            }
                        },
                        'i' | 'I' if full_cmd.id > 0 => {
                            let mut cascaded =
                                self.drop_placements(full_cmd.id, full_cmd.placement_id);
                            cascaded.extend(
                                self.remove_virtual_placements(full_cmd.id, full_cmd.placement_id),
                            );
                            if !keep_data {
                                self.free_image_if_unused(full_cmd.id);
                                for cid in cascaded {
                                    self.free_image_if_unused(cid);
                                }
                            }
                        },
                        'n' | 'N' => {
                            let count = if full_cmd.image_number == 0 {
                                1
                            } else {
                                full_cmd.image_number as usize
                            };
                            let mut newest: Vec<(u32, u64)> = self
                                .images
                                .iter()
                                .map(|(&id, img)| (id, img.version))
                                .collect();
                            newest.sort_by_key(|&(_, version)| std::cmp::Reverse(version));
                            for (id, _) in newest.into_iter().take(count) {
                                let mut cascaded = self.drop_placements(id, full_cmd.placement_id);
                                if full_cmd.placement_id == 0 {
                                    cascaded.extend(self.remove_virtual_placements(id, 0));
                                }
                                if !keep_data {
                                    self.free_image_if_unused(id);
                                    for cid in cascaded {
                                        self.free_image_if_unused(cid);
                                    }
                                }
                            }
                        },
                        'p' | 'P' => {
                            let line = self.delete_cell_line(full_cmd.y_offset);
                            let col = Self::delete_cell_col(full_cmd.x_offset);
                            self.delete_placements_where(
                                |p| Self::placement_hits_cell(p, line, col),
                                keep_data,
                            );
                        },
                        'q' | 'Q' => {
                            let line = self.delete_cell_line(full_cmd.y_offset);
                            let col = Self::delete_cell_col(full_cmd.x_offset);
                            let z = full_cmd.z_index;
                            self.delete_placements_where(
                                |p| {
                                    p.z_index == z
                                        && Self::placement_hits_cell(p, line, col)
                                },
                                keep_data,
                            );
                        },
                        'c' | 'C' => {
                            let line = cursor.line.0;
                            let col = cursor.column.0;
                            self.delete_placements_where(
                                |p| Self::placement_hits_cell(p, line, col),
                                keep_data,
                            );
                        },
                        'x' | 'X' => {
                            let col = Self::delete_cell_col(full_cmd.x_offset);
                            self.delete_placements_where(
                                |p| {
                                    p.column.0 <= col
                                        && col < p.column.0.saturating_add(p.columns)
                                },
                                keep_data,
                            );
                        },
                        'y' | 'Y' => {
                            let line = self.delete_cell_line(full_cmd.y_offset);
                            self.delete_placements_where(
                                |p| {
                                    let p_bottom = p
                                        .line
                                        .0
                                        .saturating_add(p.lines.min(i32::MAX as usize) as i32);
                                    p.line.0 <= line && line < p_bottom
                                },
                                keep_data,
                            );
                        },
                        'z' | 'Z' => {
                            let z = full_cmd.z_index;
                            self.delete_placements_where(|p| p.z_index == z, keep_data);
                        },
                        'r' | 'R' => {
                            let lo = full_cmd.x_offset;
                            let hi = full_cmd.y_offset.max(lo);
                            let ids: Vec<u32> = self
                                .images
                                .keys()
                                .copied()
                                .filter(|&id| id >= lo && id <= hi)
                                .collect();
                            for id in ids {
                                let mut cascaded = self.drop_placements(id, 0);
                                cascaded.extend(self.remove_virtual_placements(id, 0));
                                if !keep_data {
                                    self.free_image_if_unused(id);
                                    for cid in cascaded {
                                        self.free_image_if_unused(cid);
                                    }
                                }
                            }
                        },
                        'f' | 'F' => {
                            let frame_num = full_cmd.lines as u32;
                            if full_cmd.id > 0 && frame_num > 0 {
                                if let Some(img) = self.images.get_mut(&full_cmd.id) {
                                    let old_bytes = img.total_bytes();
                                    let mut changed = false;
                                    if frame_num == 1 && !img.frames.is_empty() {
                                        let promoted = img.frames.remove(0);
                                        img.pixels = promoted.pixels;
                                        img.root_gap_ms = promoted.gap_ms;
                                        changed = true;
                                    } else if frame_num > 1 {
                                        if let Some(pos) =
                                            img.frames.iter().position(|f| f.number == frame_num)
                                        {
                                            img.frames.remove(pos);
                                            changed = true;
                                        }
                                    }
                                    if changed {
                                        let new_bytes = img.total_bytes();
                                        self.total_pixels_bytes = self
                                            .total_pixels_bytes
                                            .saturating_sub(old_bytes)
                                            .saturating_add(new_bytes);
                                        if img.current_frame_idx >= img.frame_count() {
                                            img.current_frame_idx = 0;
                                        }
                                        self.next_image_version =
                                            self.next_image_version.wrapping_add(1);
                                        img.version = self.next_image_version;
                                    }
                                }
                            }
                        },
                        _ => {},
                    }
                } else if full_cmd.id > 0 {
                    self.drop_placements(full_cmd.id, 0);
                    self.remove_virtual_placements(full_cmd.id, 0);
                    self.free_image(full_cmd.id);
                } else {
                    self.clear();
                }
                if bytes_before.saturating_sub(self.total_pixels_bytes) >= 1024 * 1024 {
                    trim_heap();
                }
                (None, None)
            },
            Action::Put => {
                let id = full_cmd.id;
                if let Some(image) = self.images.get(&id) {
                    if full_cmd.parent_image_id > 0 {
                        if let Err(err) = self.validate_relative_parent(
                            id,
                            full_cmd.placement_id,
                            full_cmd.parent_image_id,
                            full_cmd.parent_placement_id,
                            full_cmd.unicode_placement,
                        ) {
                            let reply = (full_cmd.quiet < 2)
                                .then(|| format_response(id, full_cmd.image_number, err));
                            return (reply, None);
                        }
                    }
                    let src_w = if full_cmd.src_width > 0 {
                        full_cmd.src_width
                    } else {
                        image.width.saturating_sub(full_cmd.x_offset).max(1)
                    };
                    let src_h = if full_cmd.src_height > 0 {
                        full_cmd.src_height
                    } else {
                        image.height.saturating_sub(full_cmd.y_offset).max(1)
                    };
                    let (cols, lines) = compute_dimensions(
                        src_w,
                        src_h,
                        full_cmd.columns,
                        full_cmd.lines,
                        cell_width,
                        cell_height,
                    );
                    if full_cmd.unicode_placement {
                        self.virtual_placements.insert(
                            (id, full_cmd.placement_id),
                            VirtualPlacement { columns: cols, lines, z_index: full_cmd.z_index },
                        );
                    } else {
                        self.push_placement(ImagePlacement {
                            image_id: id,
                            placement_id: full_cmd.placement_id,
                            line: cursor.line,
                            column: cursor.column,
                            columns: cols,
                            lines,
                            z_index: full_cmd.z_index,
                            src_x: full_cmd.x_offset,
                            src_y: full_cmd.y_offset,
                            src_w: full_cmd.src_width,
                            src_h: full_cmd.src_height,
                            cell_x_offset: full_cmd.cell_x_offset,
                            cell_y_offset: full_cmd.cell_y_offset,
                            parent_image_id: full_cmd.parent_image_id,
                            parent_placement_id: full_cmd.parent_placement_id,
                            rel_h: full_cmd.rel_h,
                            rel_v: full_cmd.rel_v,
                        });
                    }
                    let reply = if full_cmd.quiet == 0 {
                        Some(format_response(id, full_cmd.image_number, "OK"))
                    } else {
                        None
                    };
                    let cursor_advance = (!full_cmd.cursor_movement
                        && !full_cmd.unicode_placement
                        && full_cmd.parent_image_id == 0)
                        .then_some((cols, lines, false));
                    (reply, cursor_advance)
                } else {
                    let reply = if full_cmd.quiet < 2 {
                        Some(format_response(id, full_cmd.image_number, "ENOENT"))
                    } else {
                        None
                    };
                    (reply, None)
                }
            },
            Action::Transmit | Action::TransmitAndDisplay => {
                let decoded = decode_command_payload_with_palette(
                    &full_cmd,
                    self.palette.as_deref(),
                );
                self.apply_decoded_command(full_cmd, decoded, cursor, cell_width, cell_height)
            },
            Action::Frame => {
                let decoded = (!full_cmd.payload.is_empty()).then(|| {
                    decode_command_payload_with_palette(&full_cmd, self.palette.as_deref())
                });
                self.apply_decoded_frame(full_cmd, decoded)
            },
            Action::Animate => {
                let id = full_cmd.id;
                let Some(img) = self.images.get_mut(&id) else {
                    let reply = (full_cmd.quiet < 2)
                        .then(|| format_response(id, full_cmd.image_number, "ENOENT"));
                    return (reply, None);
                };

                if full_cmd.lines > 0 && full_cmd.z_index != 0 {
                    if let Some(idx) = img.frame_index_by_number(u32::from(full_cmd.lines)) {
                        if idx == 0 {
                            img.root_gap_ms = full_cmd.z_index;
                        } else if let Some(frame) = img.frames.get_mut(idx - 1) {
                            frame.gap_ms = full_cmd.z_index;
                        }
                    }
                }
                if full_cmd.columns > 0 {
                    if let Some(idx) = img.frame_index_by_number(u32::from(full_cmd.columns)) {
                        img.current_frame_idx = idx;
                        self.next_image_version = self.next_image_version.wrapping_add(1);
                        img.version = self.next_image_version;
                    }
                }
                if full_cmd.height == 1 {
                    img.loops_remaining = None;
                } else if full_cmd.height > 1 {
                    img.loops_remaining = Some(full_cmd.height - 1);
                }
                match full_cmd.width {
                    1 => {
                        img.playback = AnimationPlayback::Stopped;
                        img.next_frame_at = None;
                    },
                    2 => {
                        img.playback = AnimationPlayback::Loading;
                        img.next_frame_at = None;
                    },
                    3 => {
                        img.playback = AnimationPlayback::Running;
                        if img.frame_count() > 1 {
                            let gap = img.frame_gap_ms(img.current_frame_idx) as u64;
                            img.next_frame_at = Some(Instant::now() + Duration::from_millis(gap));
                        }
                    },
                    _ => {},
                }
                let reply = (full_cmd.quiet == 0)
                    .then(|| format_response(id, full_cmd.image_number, "OK"));
                (reply, None)
            },
            Action::Compose => {
                let id = full_cmd.id;
                let Some(img) = self.images.get_mut(&id) else {
                    let reply = (full_cmd.quiet < 2)
                        .then(|| format_response(id, full_cmd.image_number, "ENOENT"));
                    return (reply, None);
                };
                let (Some(src_idx), Some(dst_idx)) = (
                    img.frame_index_by_number(u32::from(full_cmd.lines)),
                    img.frame_index_by_number(u32::from(full_cmd.columns)),
                ) else {
                    let reply = (full_cmd.quiet < 2)
                        .then(|| format_response(id, full_cmd.image_number, "ENOENT"));
                    return (reply, None);
                };
                let Some(src_pixels) = img.frame_pixels(src_idx).map(<[u8]>::to_vec) else {
                    return (None, None);
                };
                let mut dst_pixels = match img.frame_pixels(dst_idx) {
                    Some(p) => p.to_vec(),
                    None => return (None, None),
                };
                let w = if full_cmd.src_width > 0 { full_cmd.src_width } else { img.width };
                let h = if full_cmd.src_height > 0 { full_cmd.src_height } else { img.height };
                blit_premultiplied(
                    &mut dst_pixels,
                    img.width as usize,
                    img.height as usize,
                    &src_pixels,
                    img.width as usize,
                    img.height as usize,
                    full_cmd.x_offset as usize,
                    full_cmd.y_offset as usize,
                    full_cmd.cell_x_offset as usize,
                    full_cmd.cell_y_offset as usize,
                    w as usize,
                    h as usize,
                    full_cmd.cursor_movement,
                );
                if dst_idx == 0 {
                    img.pixels = Arc::from(dst_pixels);
                } else if let Some(frame) = img.frames.get_mut(dst_idx - 1) {
                    frame.pixels = Arc::from(dst_pixels);
                }
                if img.current_frame_idx == dst_idx {
                    self.next_image_version = self.next_image_version.wrapping_add(1);
                    img.version = self.next_image_version;
                }
                let reply = (full_cmd.quiet == 0)
                    .then(|| format_response(id, full_cmd.image_number, "OK"));
                (reply, None)
            },
        }
    }

    /// Apply a pre-decoded `Transmit`, `TransmitAndDisplay`, or `Frame` command to terminal state.
    pub fn apply_decoded_command(
        &mut self,
        full_cmd: GraphicsCommand,
        decoded: Result<DecodedImage, &'static str>,
        cursor: Point,
        cell_width: f32,
        cell_height: f32,
    ) -> (Option<String>, Option<(usize, usize, bool)>) {
        let action = full_cmd.action.unwrap_or(Action::Transmit);
        if action == Action::Frame {
            return self.apply_decoded_frame(full_cmd, Some(decoded));
        }
        let DecodedImage { width, height, pixels } = match decoded {
            Ok(res) => res,
            Err(e) => {
                debug!("Kitty graphics decode error: {e}");
                let id = full_cmd.id;
                let reply = if (id > 0 || full_cmd.image_number > 0) && full_cmd.quiet < 2 {
                    Some(format_response(id, full_cmd.image_number, &format!("EINVAL: {e}")))
                } else {
                    None
                };
                return (reply, None);
            },
        };

        let image_id = if full_cmd.id == 0 {
            self.next_auto_id += 1;
            self.next_auto_id
        } else {
            full_cmd.id
        };

        if action == Action::TransmitAndDisplay && full_cmd.parent_image_id > 0 {
            if let Err(err) = self.validate_relative_parent(
                image_id,
                full_cmd.placement_id,
                full_cmd.parent_image_id,
                full_cmd.parent_placement_id,
                full_cmd.unicode_placement,
            ) {
                let reply = (full_cmd.quiet < 2)
                    .then(|| format_response(image_id, full_cmd.image_number, err));
                return (reply, None);
            }
        }

        self.next_image_version = self.next_image_version.wrapping_add(1);
        let pixel_len = pixels.len();
        if let Some(old) = self.images.insert(
            image_id,
            StoredImage {
                id: image_id,
                width,
                height,
                pixels: Arc::from(pixels),
                version: self.next_image_version,
                transient: full_cmd.transient,
                root_gap_ms: 0,
                frames: Vec::new(),
                next_frame_number: 2,
                playback: AnimationPlayback::Stopped,
                current_frame_idx: 0,
                loops_remaining: None,
                next_frame_at: None,
            },
        ) {
            self.total_pixels_bytes =
                self.total_pixels_bytes.saturating_sub(old.total_bytes());
        }
        self.total_pixels_bytes += pixel_len;

        self.evict_unreferenced_if_needed(image_id);

        let cursor_advance = if action == Action::TransmitAndDisplay {
            let src_w = if full_cmd.src_width > 0 {
                full_cmd.src_width
            } else {
                width.saturating_sub(full_cmd.x_offset).max(1)
            };
            let src_h = if full_cmd.src_height > 0 {
                full_cmd.src_height
            } else {
                height.saturating_sub(full_cmd.y_offset).max(1)
            };
            let (cols, lines) = compute_dimensions(
                src_w,
                src_h,
                full_cmd.columns,
                full_cmd.lines,
                cell_width,
                cell_height,
            );

            if full_cmd.unicode_placement {
                self.virtual_placements.insert(
                    (image_id, full_cmd.placement_id),
                    VirtualPlacement { columns: cols, lines, z_index: full_cmd.z_index },
                );
                None // Don't move cursor for U=1
            } else {
                self.push_placement(ImagePlacement {
                    image_id,
                    placement_id: full_cmd.placement_id,
                    line: cursor.line,
                    column: cursor.column,
                    columns: cols,
                    lines,
                    z_index: full_cmd.z_index,
                    src_x: full_cmd.x_offset,
                    src_y: full_cmd.y_offset,
                    src_w: full_cmd.src_width,
                    src_h: full_cmd.src_height,
                    cell_x_offset: full_cmd.cell_x_offset,
                    cell_y_offset: full_cmd.cell_y_offset,
                    parent_image_id: full_cmd.parent_image_id,
                    parent_placement_id: full_cmd.parent_placement_id,
                    rel_h: full_cmd.rel_h,
                    rel_v: full_cmd.rel_v,
                });
                (!full_cmd.cursor_movement && full_cmd.parent_image_id == 0)
                    .then_some((cols, lines, false))
            }
        } else {
            None
        };

        let reply = if full_cmd.quiet == 0 {
            Some(format_response(image_id, full_cmd.image_number, "OK"))
        } else {
            None
        };

        (reply, cursor_advance)
    }

    /// Apply a frame upload (`a=f`) whose optional payload has already been decoded.
    fn apply_decoded_frame(
        &mut self,
        full_cmd: GraphicsCommand,
        decoded: Option<Result<DecodedImage, &'static str>>,
    ) -> (Option<String>, Option<(usize, usize, bool)>) {
        let id = full_cmd.id;
        let Some((img_w, img_h, base_frame)) = self.images.get(&id).map(|img| {
            let base = if full_cmd.columns > 0 {
                img.frame_index_by_number(u32::from(full_cmd.columns))
                    .and_then(|idx| img.frame_pixels(idx))
                    .map(<[u8]>::to_vec)
            } else {
                let bg = full_cmd.bg_color.to_be_bytes();
                let mut px = bg;
                premultiply_alpha(&mut px);
                let count = (img.width as usize).saturating_mul(img.height as usize);
                let mut buf = Vec::with_capacity(count.saturating_mul(4));
                for _ in 0..count {
                    buf.extend_from_slice(&px);
                }
                Some(buf)
            };
            (img.width, img.height, base)
        }) else {
            let reply = (full_cmd.quiet < 2)
                .then(|| format_response(id, full_cmd.image_number, "ENOENT"));
            return (reply, None);
        };

        let Some(mut canvas) = base_frame else {
            let reply = (full_cmd.quiet < 2)
                .then(|| format_response(id, full_cmd.image_number, "ENOENT"));
            return (reply, None);
        };

        if let Some(decoded) = decoded {
            let DecodedImage { width: fw, height: fh, pixels: src } = match decoded {
                Ok(img) => img,
                Err(e) => {
                    let reply = (full_cmd.quiet < 2).then(|| {
                        format_response(id, full_cmd.image_number, &format!("EINVAL: {e}"))
                    });
                    return (reply, None);
                },
            };
            let overwrite = full_cmd.cell_x_offset == 1;
            blit_premultiplied(
                &mut canvas,
                img_w as usize,
                img_h as usize,
                &src,
                fw as usize,
                fh as usize,
                full_cmd.x_offset as usize,
                full_cmd.y_offset as usize,
                0,
                0,
                fw as usize,
                fh as usize,
                overwrite,
            );
        }

        let target_num = u32::from(full_cmd.lines);
        let assigned_num = {
            let Some(img) = self.images.get_mut(&id) else {
                return (None, None);
            };
            let old_bytes = img.total_bytes();
            let assigned = if target_num == 1 {
                img.pixels = Arc::from(canvas);
                if full_cmd.z_index != 0 {
                    img.root_gap_ms = full_cmd.z_index;
                }
                1
            } else if target_num > 1 {
                if let Some(existing) = img.frames.iter_mut().find(|f| f.number == target_num) {
                    existing.pixels = Arc::from(canvas);
                    if full_cmd.z_index != 0 {
                        existing.gap_ms = full_cmd.z_index;
                    }
                } else {
                    img.frames.push(AnimationFrame {
                        number: target_num,
                        pixels: Arc::from(canvas),
                        gap_ms: full_cmd.z_index,
                    });
                    img.next_frame_number = img.next_frame_number.max(target_num + 1);
                }
                target_num
            } else {
                let num = img.next_frame_number.max(2);
                img.next_frame_number = num + 1;
                img.frames.push(AnimationFrame {
                    number: num,
                    pixels: Arc::from(canvas),
                    gap_ms: full_cmd.z_index,
                });
                num
            };
            let new_bytes = img.total_bytes();
            self.total_pixels_bytes = self
                .total_pixels_bytes
                .saturating_sub(old_bytes)
                .saturating_add(new_bytes);
            self.next_image_version = self.next_image_version.wrapping_add(1);
            img.version = self.next_image_version;
            assigned
        };
        self.evict_unreferenced_if_needed(id);

        let reply = (full_cmd.quiet == 0).then(|| {
            if full_cmd.image_number > 0 {
                format!(
                    "\x1b_Gi={id},I={},r={assigned_num};OK\x1b\\",
                    full_cmd.image_number
                )
            } else {
                format!("\x1b_Gi={id},r={assigned_num};OK\x1b\\")
            }
        });
        (reply, None)
    }
}

/// Whether a completed graphics command should be decoded on a background worker thread.
pub fn should_decode_async(cmd: &GraphicsCommand) -> bool {
    let action = cmd.action.unwrap_or(Action::Transmit);
    if !matches!(action, Action::Transmit | Action::TransmitAndDisplay | Action::Frame) {
        return false;
    }
    if cmd.payload.is_empty() {
        return false;
    }
    cmd.format == Some(Format::Png)
        || matches!(cmd.medium, Some(Medium::File | Medium::TempFile | Medium::SharedMemory))
        || cmd.compression == Some(Compression::Zlib)
        || cmd.payload.len() >= 64 * 1024
}

/// Decode and premultiply a `GraphicsCommand` payload without touching terminal state.
pub fn decode_command_payload(cmd: &GraphicsCommand) -> Result<DecodedImage, &'static str> {
    decode_command_payload_with_palette(cmd, None)
}

/// Decode and premultiply a `GraphicsCommand` payload using an optional active theme palette.
pub fn decode_command_payload_with_palette(
    cmd: &GraphicsCommand,
    palette: Option<&GraphicsPalette>,
) -> Result<DecodedImage, &'static str> {
    let (width, height, mut pixels) = decode_payload(cmd, palette)?;
    premultiply_alpha(&mut pixels);
    Ok(DecodedImage { width, height, pixels })
}

fn format_response(id: u32, image_number: u32, body: &str) -> String {
    if image_number > 0 {
        if id > 0 {
            format!("\x1b_Gi={id},I={image_number};{body}\x1b\\")
        } else {
            format!("\x1b_GI={image_number};{body}\x1b\\")
        }
    } else {
        format!("\x1b_Gi={id};{body}\x1b\\")
    }
}

/// Build a Kitty 0.50 `e=` feature query response echoing only supported keys.
fn feature_query_response(cmd: &GraphicsCommand) -> String {
    let mut parts: Vec<String> = Vec::new();
    if cmd.id > 0 {
        parts.push(format!("i={}", cmd.id));
    }
    if cmd.image_number > 0 {
        parts.push(format!("I={}", cmd.image_number));
    }

    let Some(target) = cmd.query_action else {
        return format!("\x1b_G{};OK\x1b\\", parts.join(","));
    };
    let action_supported = matches!(target, 't' | 'T' | 'p' | 'd' | 'q' | 'f' | 'a' | 'c');
    if !action_supported {
        return format!("\x1b_G{};OK\x1b\\", parts.join(","));
    }

    parts.push(format!("e={target}"));
    for (key, val) in &cmd.query_keys {
        if val.is_empty() {
            continue;
        }
        let supported = match key.as_str() {
            "t" => matches!(val.as_str(), "d" | "f" | "t" | "s"),
            "f" => matches!(val.as_str(), "8" | "16" | "24" | "32" | "100"),
            "o" => val == "z",
            "U" | "C" | "N" => val == "1",
            "d" => matches!(
                val.as_str(),
                "a" | "A"
                    | "i"
                    | "I"
                    | "n"
                    | "N"
                    | "p"
                    | "P"
                    | "q"
                    | "Q"
                    | "c"
                    | "C"
                    | "x"
                    | "X"
                    | "y"
                    | "Y"
                    | "z"
                    | "Z"
                    | "r"
                    | "R"
                    | "f"
                    | "F"
            ),
            "p" | "s" | "v" | "w" | "h" | "x" | "y" | "X" | "Y" | "c" | "r" | "z" | "S" | "O"
            | "m" | "q" | "P" | "Q" | "H" | "V" => true,
            _ => false,
        };
        if supported {
            parts.push(format!("{key}={val}"));
        }
    }

    format!("\x1b_G{};OK\x1b\\", parts.join(","))
}

fn compute_dimensions(
    pixel_w: u32,
    pixel_h: u32,
    req_cols: u16,
    req_lines: u16,
    cell_w: f32,
    cell_h: f32,
) -> (usize, usize) {
    let cw = cell_w.max(1.0);
    let ch = cell_h.max(1.0);

    match (req_cols, req_lines) {
        (c, r) if c > 0 && r > 0 => (c as usize, r as usize),
        (c, 0) if c > 0 => {
            let width_px = c as f32 * cw;
            let aspect = pixel_h as f32 / pixel_w.max(1) as f32;
            let height_px = width_px * aspect;
            let lines = (height_px / ch).ceil().max(1.0) as usize;
            (c as usize, lines)
        },
        (0, r) if r > 0 => {
            let height_px = r as f32 * ch;
            let aspect = pixel_w as f32 / pixel_h.max(1) as f32;
            let width_px = height_px * aspect;
            let cols = (width_px / cw).ceil().max(1.0) as usize;
            (cols, r as usize)
        },
        _ => {
            let cols = (pixel_w as f32 / cw).ceil().max(1.0) as usize;
            let lines = (pixel_h as f32 / ch).ceil().max(1.0) as usize;
            (cols, lines)
        },
    }
}

fn decode_base64(payload: &[u8]) -> Result<Vec<u8>, &'static str> {
    if payload.iter().any(|b| b.is_ascii_whitespace()) {
        let filtered: Vec<u8> =
            payload.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
        Base64.decode(&filtered).map_err(|_| "Base64 decode failed")
    } else {
        Base64.decode(payload).map_err(|_| "Base64 decode failed")
    }
}

fn decode_payload(
    cmd: &GraphicsCommand,
    palette: Option<&GraphicsPalette>,
) -> Result<(u32, u32, Vec<u8>), &'static str> {
    let medium = cmd.medium.unwrap_or(Medium::Direct);
    let raw_bytes = match medium {
        Medium::Direct => decode_base64(&cmd.payload)?,
        Medium::File | Medium::TempFile => {
            const FILE_READ_ERROR: &str = "File read failed";
            let path_bytes = decode_base64(&cmd.payload).unwrap_or_else(|_| cmd.payload.clone());
            let path_str =
                std::str::from_utf8(&path_bytes).map_err(|_| FILE_READ_ERROR)?.trim();
            let canonical = std::fs::canonicalize(path_str).map_err(|_| FILE_READ_ERROR)?;
            if is_sensitive_path(&canonical) {
                return Err(FILE_READ_ERROR);
            }
            let mut file = {
                #[cfg(target_family = "unix")]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    std::fs::OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                        .open(&canonical)
                        .map_err(|_| FILE_READ_ERROR)?
                }
                #[cfg(not(target_family = "unix"))]
                {
                    std::fs::File::open(&canonical).map_err(|_| FILE_READ_ERROR)?
                }
            };
            let metadata = file.metadata().map_err(|_| FILE_READ_ERROR)?;
            if !metadata.is_file() {
                return Err(FILE_READ_ERROR);
            }
            let limit = MAX_GRAPHICS_PAYLOAD_SIZE;
            if cmd.data_sz as usize > limit {
                return Err(FILE_READ_ERROR);
            }
            if cmd.data_offset > 0 {
                file.seek(SeekFrom::Start(u64::from(cmd.data_offset)))
                    .map_err(|_| FILE_READ_ERROR)?;
            }
            let mut data = Vec::new();
            let read_cap = if cmd.data_sz > 0 {
                cmd.data_sz as u64
            } else {
                limit as u64 + 1
            };
            file.take(read_cap).read_to_end(&mut data).map_err(|_| FILE_READ_ERROR)?;
            if data.len() > limit {
                return Err(FILE_READ_ERROR);
            }
            if medium == Medium::TempFile && temp_file_deletable(&canonical) {
                let _ = std::fs::remove_file(&canonical);
            }
            data
        },
        Medium::SharedMemory => {
            let name_bytes =
                decode_base64(&cmd.payload).map_err(|_| "Base64 decode failed for SHM name")?;
            let name_str = std::str::from_utf8(&name_bytes).map_err(|_| "Invalid SHM name")?;
            let name = name_str.trim();
            read_shm(name, cmd.data_sz as usize, cmd.data_offset as usize)?
        },
    };

    if raw_bytes.len() > MAX_GRAPHICS_PAYLOAD_SIZE {
        return Err("Payload size exceeds maximum limit");
    }

    let mut raw_bytes = match cmd.compression {
        None => raw_bytes,
        Some(Compression::Zlib) => miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(
            &raw_bytes,
            MAX_GRAPHICS_PAYLOAD_SIZE,
        )
        .map_err(|_| "Zlib decompression failed")?,
        Some(Compression::Unsupported) => return Err("Unsupported compression"),
    };

    if raw_bytes.len() > MAX_GRAPHICS_PAYLOAD_SIZE {
        return Err("Payload size exceeds maximum limit");
    }

    let format = cmd.format.unwrap_or(Format::Rgba);
    match format {
        Format::Png => decode_png(raw_bytes),
        Format::Rgba => {
            let w = cmd.width;
            let h = cmd.height;
            if w == 0 || h == 0 {
                return Err("Missing width or height for raw RGBA");
            }
            let expected_len = rgba_buffer_len(w, h)?;
            if raw_bytes.len() < expected_len {
                return Err("RGBA payload truncated");
            }
            raw_bytes.truncate(expected_len);
            Ok((w, h, raw_bytes))
        },
        Format::Rgb => {
            let w = cmd.width;
            let h = cmd.height;
            if w == 0 || h == 0 {
                return Err("Missing width or height for raw RGB");
            }
            let rgba_len = rgba_buffer_len(w, h)?;
            let expected_len = rgba_len / 4 * 3;
            if raw_bytes.len() < expected_len {
                return Err("RGB payload truncated");
            }
            raw_bytes.truncate(expected_len);
            let rgba = expand_rgb_in_place(raw_bytes, rgba_len / 4);
            Ok((w, h, rgba))
        },
        Format::Indexed => {
            let w = cmd.width;
            let h = cmd.height;
            if w == 0 || h == 0 {
                return Err("Missing width or height for indexed image");
            }
            let rgba_len = rgba_buffer_len(w, h)?;
            let pixels = rgba_len / 4;
            if raw_bytes.len() < pixels {
                return Err("Indexed payload truncated");
            }
            Ok((w, h, expand_indexed_to_rgba(&raw_bytes[..pixels], false, palette)))
        },
        Format::IndexedAlpha => {
            let w = cmd.width;
            let h = cmd.height;
            if w == 0 || h == 0 {
                return Err("Missing width or height for indexed-alpha image");
            }
            let rgba_len = rgba_buffer_len(w, h)?;
            let expected_len = rgba_len / 2;
            if raw_bytes.len() < expected_len {
                return Err("Indexed-alpha payload truncated");
            }
            Ok((w, h, expand_indexed_to_rgba(&raw_bytes[..expected_len], true, palette)))
        },
    }
}

/// Refuse special/sensitive paths for file transmission even after symlink resolution.
fn is_sensitive_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let proc_or_sys = s == "/proc" || s.starts_with("/proc/") || s == "/sys" || s.starts_with("/sys/");
    let dev = s == "/dev" || (s.starts_with("/dev/") && !s.starts_with("/dev/shm/"));
    proc_or_sys || dev
}

/// Only delete temporary files created in a known temp directory for the graphics protocol.
fn temp_file_deletable(path: &Path) -> bool {
    let Some(s) = path.to_str() else { return false };
    if !s.contains("tty-graphics-protocol") {
        return false;
    }
    let mut dirs: Vec<PathBuf> = vec![PathBuf::from("/tmp"), PathBuf::from("/dev/shm")];
    if let Some(tmp) = std::env::var_os("TMPDIR") {
        dirs.push(PathBuf::from(tmp));
    }
    dirs.push(std::env::temp_dir());
    dirs.into_iter().any(|dir| {
        let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        path.starts_with(dir)
    })
}

#[cfg(target_family = "unix")]
fn read_shm(name: &str, hint_size: usize, offset: usize) -> Result<Vec<u8>, &'static str> {
    use std::ffi::CString;
    let cname = CString::new(name).map_err(|_| "Invalid SHM name")?;
    unsafe {
        let fd = libc::shm_open(cname.as_ptr(), libc::O_RDONLY, 0);
        if fd < 0 {
            return Err("shm_open failed");
        }

        // Get actual size via fstat
        let mut stat: libc::stat = std::mem::zeroed();
        if libc::fstat(fd, &mut stat) < 0 {
            libc::close(fd);
            return Err("fstat on SHM failed");
        }
        let size = if stat.st_size > 0 {
            stat.st_size as usize
        } else if hint_size > 0 {
            offset.saturating_add(hint_size)
        } else {
            libc::close(fd);
            return Err("SHM has zero size");
        };

        if size > MAX_GRAPHICS_PAYLOAD_SIZE {
            libc::close(fd);
            return Err("SHM payload size exceeds maximum limit");
        }
        if offset > size {
            libc::close(fd);
            return Err("SHM offset out of bounds");
        }
        let end = if hint_size > 0 {
            let Some(end) = offset.checked_add(hint_size).filter(|&e| e <= size) else {
                libc::close(fd);
                return Err("SHM offset/size out of bounds");
            };
            end
        } else {
            size
        };

        let ptr = libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd,
            0,
        );
        libc::close(fd);

        if ptr == libc::MAP_FAILED {
            return Err("mmap of SHM failed");
        }

        let data = std::slice::from_raw_parts(ptr as *const u8, size)[offset..end].to_vec();
        libc::munmap(ptr, size);
        // Unlink so yazi knows we consumed it
        libc::shm_unlink(cname.as_ptr());
        Ok(data)
    }
}

#[cfg(not(target_family = "unix"))]
fn read_shm(_name: &str, _hint_size: usize, _offset: usize) -> Result<Vec<u8>, &'static str> {
    Err("Shared memory transport is not supported on this platform")
}

/// Validate image dimensions and return the size in bytes of an RGBA buffer.
fn rgba_buffer_len(width: u32, height: u32) -> Result<usize, &'static str> {
    if width == 0 || height == 0 {
        return Err("Invalid image dimensions");
    }
    let len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or("Image dimensions too large")?;
    if len > MAX_GRAPHICS_PAYLOAD_SIZE {
        return Err("Image dimensions exceed maximum size");
    }
    Ok(len)
}

/// Map a Kitty 0.50 `f=8` / `f=16` palette index to RGB using the standard
/// xterm 256-color table (with sensible defaults for special indices 248..=255).
fn palette_rgb(index: u8) -> [u8; 3] {
    const ANSI16: [[u8; 3]; 16] = [
        [0, 0, 0],
        [205, 0, 0],
        [0, 205, 0],
        [205, 205, 0],
        [0, 0, 238],
        [205, 0, 205],
        [0, 205, 205],
        [229, 229, 229],
        [127, 127, 127],
        [255, 0, 0],
        [0, 255, 0],
        [255, 255, 0],
        [92, 92, 255],
        [255, 0, 255],
        [0, 255, 255],
        [255, 255, 255],
    ];
    match index {
        0..=15 => ANSI16[index as usize],
        16..=231 => {
            const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let idx = index - 16;
            let r = idx / 36;
            let g = (idx % 36) / 6;
            let b = idx % 6;
            [CUBE[r as usize], CUBE[g as usize], CUBE[b as usize]]
        },
        232..=247 => {
            let v = 8 + 10 * (index - 232);
            [v, v, v]
        },
        // Special Kitty palette indices 248..=255 (fallback neutral values).
        248 => [0, 0, 0],       // default bg
        249 => [229, 229, 229], // default fg
        250 => [68, 71, 90],    // selection bg
        251 => [255, 255, 255], // selection fg
        252 => [255, 255, 255], // cursor
        253 => [0, 0, 0],       // cursor text
        254 => [92, 92, 255],   // URL highlight
        255 => [255, 255, 255], // reserved
    }
}

fn expand_indexed_to_rgba(
    data: &[u8],
    has_alpha: bool,
    palette: Option<&GraphicsPalette>,
) -> Vec<u8> {
    let lookup = |idx: u8| match palette {
        Some(p) => p[idx as usize],
        None => palette_rgb(idx),
    };
    if has_alpha {
        let mut out = Vec::with_capacity(data.len() * 2);
        for px in data.chunks_exact(2) {
            let [r, g, b] = lookup(px[0]);
            out.extend_from_slice(&[r, g, b, px[1]]);
        }
        out
    } else {
        let mut out = Vec::with_capacity(data.len() * 4);
        for &idx in data {
            let [r, g, b] = lookup(idx);
            out.extend_from_slice(&[r, g, b, 255]);
        }
        out
    }
}

/// Blit a premultiplied-alpha RGBA rectangle onto `dst`, clipped to bounds.
#[allow(clippy::too_many_arguments)]
fn blit_premultiplied(
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_x: usize,
    dst_y: usize,
    src_x: usize,
    src_y: usize,
    copy_w: usize,
    copy_h: usize,
    overwrite: bool,
) {
    if dst_x >= dst_w || dst_y >= dst_h || src_x >= src_w || src_y >= src_h {
        return;
    }
    let w = copy_w.min(dst_w - dst_x).min(src_w - src_x);
    let h = copy_h.min(dst_h - dst_y).min(src_h - src_y);
    for row in 0..h {
        for col in 0..w {
            let si = ((src_y + row) * src_w + (src_x + col)) * 4;
            let di = ((dst_y + row) * dst_w + (dst_x + col)) * 4;
            if overwrite {
                dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
            } else {
                let sa = u16::from(src[si + 3]);
                let inv_a = 255 - sa;
                dst[di] = src[si].saturating_add(((u16::from(dst[di]) * inv_a + 127) / 255) as u8);
                dst[di + 1] =
                    src[si + 1].saturating_add(((u16::from(dst[di + 1]) * inv_a + 127) / 255) as u8);
                dst[di + 2] =
                    src[si + 2].saturating_add(((u16::from(dst[di + 2]) * inv_a + 127) / 255) as u8);
                dst[di + 3] =
                    src[si + 3].saturating_add(((u16::from(dst[di + 3]) * inv_a + 127) / 255) as u8);
            }
        }
    }
}

/// Premultiply straight-alpha RGBA pixels in place so bilinear filtering
/// (`gl::LINEAR`) does not bleed dark RGB values from transparent texels.
fn premultiply_alpha(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 255 {
            continue;
        }
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else {
            let a = u16::from(a);
            px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
            px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
            px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
        }
    }
}

/// Expand tightly packed RGB triplets to RGBA in-place, growing the buffer once.
fn expand_rgb_in_place(mut buf: Vec<u8>, pixels: usize) -> Vec<u8> {
    let rgba_len = pixels * 4;
    buf.truncate(pixels * 3);
    buf.resize(rgba_len, 255);
    for i in (0..pixels).rev() {
        let (s, d) = (i * 3, i * 4);
        let (r, g, b) = (buf[s], buf[s + 1], buf[s + 2]);
        buf[d] = r;
        buf[d + 1] = g;
        buf[d + 2] = b;
        buf[d + 3] = 255;
    }
    buf
}

/// Expand tightly packed grayscale-alpha pairs to RGBA in-place.
fn expand_gray_alpha_in_place(mut buf: Vec<u8>, pixels: usize) -> Vec<u8> {
    let rgba_len = pixels * 4;
    buf.truncate(pixels * 2);
    buf.resize(rgba_len, 0);
    for i in (0..pixels).rev() {
        let (s, d) = (i * 2, i * 4);
        let (gray, alpha) = (buf[s], buf[s + 1]);
        buf[d] = gray;
        buf[d + 1] = gray;
        buf[d + 2] = gray;
        buf[d + 3] = alpha;
    }
    buf
}

/// Expand single-channel grayscale bytes to RGBA in-place.
fn expand_gray_in_place(mut buf: Vec<u8>, pixels: usize) -> Vec<u8> {
    let rgba_len = pixels * 4;
    buf.truncate(pixels);
    buf.resize(rgba_len, 255);
    for i in (0..pixels).rev() {
        let gray = buf[i];
        let d = i * 4;
        buf[d] = gray;
        buf[d + 1] = gray;
        buf[d + 2] = gray;
        buf[d + 3] = 255;
    }
    buf
}

fn decode_png(bytes: Vec<u8>) -> Result<(u32, u32, Vec<u8>), &'static str> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    // Expand palette/low bit-depth/tRNS images and downscale 16-bit samples to 8-bit.
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|_| "PNG header decode failed")?;
    let (width, height) = {
        let info = reader.info();
        (info.width, info.height)
    };
    let rgba_len = rgba_buffer_len(width, height)?;
    let output_size = reader.output_buffer_size();
    if output_size > rgba_len || output_size > MAX_GRAPHICS_PAYLOAD_SIZE {
        return Err("PNG output exceeds maximum size");
    }
    let mut buf = vec![0; output_size];
    let info = reader.next_frame(&mut buf).map_err(|_| "PNG frame decode failed")?;
    let (info_width, info_height) = (info.width, info.height);
    let color_type = info.color_type;
    let buffer_size = info.buffer_size();
    // Drop the decoder and compressed input buffer before expanding pixels.
    drop(reader);
    if info_width != width || info_height != height {
        return Err("PNG dimensions changed between frames");
    }
    let pixels = (width as usize) * (height as usize);

    let rgba = match color_type {
        png::ColorType::Rgba => {
            buf.truncate(buffer_size);
            buf
        },
        png::ColorType::Rgb => expand_rgb_in_place(buf, pixels),
        png::ColorType::GrayscaleAlpha => expand_gray_alpha_in_place(buf, pixels),
        png::ColorType::Grayscale => expand_gray_in_place(buf, pixels),
        png::ColorType::Indexed => return Err("Indexed PNG not supported"),
    };
    if rgba.len() != rgba_len {
        return Err("PNG decoded size mismatch");
    }

    Ok((width, height, rgba))
}

#[derive(Debug, PartialEq, Eq)]
pub enum GraphicsStreamItem<'a> {
    Text(&'a [u8]),
    Graphics(Vec<u8>),
    Osc9(Vec<u8>),
    Osc99(Vec<u8>),
}

/// Stream interceptor that extracts `\x1b_G ... (\x1b\ | \x07)` and
/// desktop notification sequences (`OSC 9;` / `OSC 99;`) from incoming PTY bytes.
#[derive(Default)]
pub struct GraphicsStreamParser {
    state: StreamState,
    buffer: Vec<u8>,
}

#[derive(Default, PartialEq, Eq)]
enum StreamState {
    #[default]
    Ground,
    Esc,
    ApcStart,
    KittyGraphics,
    KittyGraphicsEsc,
    OscStart,
    Osc9,
    Osc99,
    Osc9Body,
    Osc9BodyEsc,
    Osc99Body,
    Osc99BodyEsc,
}

impl GraphicsStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Advance stream parser with incoming chunk.
    pub fn advance<'a, F>(&mut self, bytes: &'a [u8], mut callback: F)
    where
        F: FnMut(GraphicsStreamItem<'a>),
    {
        let mut normal_start = 0;
        let mut i = 0;

        while i < bytes.len() {
            match self.state {
                StreamState::Ground => {
                    if let Some(rel) = memchr::memchr(0x1b, &bytes[i..]) {
                        let esc_pos = i + rel;
                        if esc_pos > normal_start {
                            callback(GraphicsStreamItem::Text(&bytes[normal_start..esc_pos]));
                        }
                        self.state = StreamState::Esc;
                        i = esc_pos + 1;
                        continue;
                    } else {
                        break;
                    }
                },
                StreamState::Esc => {
                    let b = bytes[i];
                    if b == b'_' {
                        self.state = StreamState::ApcStart;
                    } else if b == b']' {
                        self.state = StreamState::OscStart;
                    } else {
                        callback(GraphicsStreamItem::Text(&[0x1b]));
                        normal_start = i;
                        self.state = StreamState::Ground;
                        continue;
                    }
                },
                StreamState::ApcStart => {
                    let b = bytes[i];
                    if b == b'G' {
                        self.state = StreamState::KittyGraphics;
                        self.buffer.clear();
                    } else {
                        callback(GraphicsStreamItem::Text(&[0x1b, b'_']));
                        normal_start = i;
                        self.state = StreamState::Ground;
                        continue;
                    }
                },
                StreamState::OscStart => {
                    let b = bytes[i];
                    if b == b'9' {
                        self.state = StreamState::Osc9;
                    } else {
                        callback(GraphicsStreamItem::Text(&[0x1b, b']']));
                        normal_start = i;
                        self.state = StreamState::Ground;
                        continue;
                    }
                },
                StreamState::Osc9 => {
                    let b = bytes[i];
                    if b == b';' {
                        self.state = StreamState::Osc9Body;
                        self.buffer.clear();
                    } else if b == b'9' {
                        self.state = StreamState::Osc99;
                    } else {
                        callback(GraphicsStreamItem::Text(&[0x1b, b']', b'9']));
                        normal_start = i;
                        self.state = StreamState::Ground;
                        continue;
                    }
                },
                StreamState::Osc99 => {
                    let b = bytes[i];
                    if b == b';' {
                        self.state = StreamState::Osc99Body;
                        self.buffer.clear();
                    } else {
                        callback(GraphicsStreamItem::Text(&[0x1b, b']', b'9', b'9']));
                        normal_start = i;
                        self.state = StreamState::Ground;
                        continue;
                    }
                },
                StreamState::Osc9Body | StreamState::Osc99Body => {
                    let is_osc99 = self.state == StreamState::Osc99Body;
                    let limit = crate::notifications::MAX_NOTIFICATION_PAYLOAD_SIZE;
                    if let Some(rel) = memchr::memchr2(0x1b, 0x07, &bytes[i..]) {
                        let end = i + rel;
                        if self.buffer.len().saturating_add(rel) >= limit {
                            self.buffer.clear();
                            self.state = StreamState::Ground;
                            normal_start = end + 1;
                        } else {
                            self.buffer.extend_from_slice(&bytes[i..end]);
                            if bytes[end] == 0x07 {
                                let payload = std::mem::take(&mut self.buffer);
                                callback(if is_osc99 {
                                    GraphicsStreamItem::Osc99(payload)
                                } else {
                                    GraphicsStreamItem::Osc9(payload)
                                });
                                self.state = StreamState::Ground;
                                normal_start = end + 1;
                            } else {
                                self.state = if is_osc99 {
                                    StreamState::Osc99BodyEsc
                                } else {
                                    StreamState::Osc9BodyEsc
                                };
                            }
                        }
                        i = end + 1;
                        continue;
                    } else {
                        let rem = bytes.len() - i;
                        if self.buffer.len().saturating_add(rem) >= limit {
                            self.buffer.clear();
                            self.state = StreamState::Ground;
                            normal_start = bytes.len();
                        } else {
                            self.buffer.extend_from_slice(&bytes[i..]);
                        }
                        break;
                    }
                },
                StreamState::Osc9BodyEsc | StreamState::Osc99BodyEsc => {
                    let b = bytes[i];
                    let is_osc99 = self.state == StreamState::Osc99BodyEsc;
                    if b == b'\\' {
                        let payload = std::mem::take(&mut self.buffer);
                        callback(if is_osc99 {
                            GraphicsStreamItem::Osc99(payload)
                        } else {
                            GraphicsStreamItem::Osc9(payload)
                        });
                        self.state = StreamState::Ground;
                        normal_start = i + 1;
                    } else {
                        self.buffer.push(0x1b);
                        self.buffer.push(b);
                        self.state = if is_osc99 {
                            StreamState::Osc99Body
                        } else {
                            StreamState::Osc9Body
                        };
                    }
                },
                StreamState::KittyGraphics => {
                    if let Some(rel) = memchr::memchr2(0x1b, 0x07, &bytes[i..]) {
                        let end = i + rel;
                        if self.buffer.len().saturating_add(rel) >= MAX_GRAPHICS_PAYLOAD_SIZE {
                            self.buffer.clear();
                            self.state = StreamState::Ground;
                            normal_start = end + 1;
                        } else {
                            self.buffer.extend_from_slice(&bytes[i..end]);
                            if bytes[end] == 0x07 {
                                let payload = std::mem::take(&mut self.buffer);
                                callback(GraphicsStreamItem::Graphics(payload));
                                self.state = StreamState::Ground;
                                normal_start = end + 1;
                            } else {
                                self.state = StreamState::KittyGraphicsEsc;
                            }
                        }
                        i = end + 1;
                        continue;
                    } else {
                        let rem = bytes.len() - i;
                        if self.buffer.len().saturating_add(rem) >= MAX_GRAPHICS_PAYLOAD_SIZE {
                            self.buffer.clear();
                            self.state = StreamState::Ground;
                            normal_start = bytes.len();
                        } else {
                            self.buffer.extend_from_slice(&bytes[i..]);
                        }
                        break;
                    }
                },
                StreamState::KittyGraphicsEsc => {
                    let b = bytes[i];
                    if b == b'\\' {
                        let payload = std::mem::take(&mut self.buffer);
                        callback(GraphicsStreamItem::Graphics(payload));
                        self.state = StreamState::Ground;
                        normal_start = i + 1;
                    } else {
                        self.buffer.push(0x1b);
                        self.buffer.push(b);
                        self.state = StreamState::KittyGraphics;
                    }
                },
            }
            i += 1;
        }

        if self.state == StreamState::Ground && normal_start < bytes.len() {
            callback(GraphicsStreamItem::Text(&bytes[normal_start..]));
        }
    }
}

/// Decode combining diacritics into 0-based offset for Kitty Unicode Placeholders (U+10EEEE).
/// Follows the canonical mapping defined in Kitty's rowcolumn-diacritics.c / rowcolumn-diacritics.txt.
pub fn diacritic_to_num(code: u32) -> Option<usize> {
    let num = match code {
        0x305..=0x306 => code - 0x305 + 1,
        0x30d..=0x30f => code - 0x30d + 2,
        0x310..=0x311 => code - 0x310 + 4,
        0x312..=0x313 => code - 0x312 + 5,
        0x33d..=0x340 => code - 0x33d + 6,
        0x346..=0x347 => code - 0x346 + 9,
        0x34a..=0x34d => code - 0x34a + 10,
        0x350..=0x353 => code - 0x350 + 13,
        0x357..=0x358 => code - 0x357 + 16,
        0x35b..=0x35c => code - 0x35b + 17,
        0x363..=0x370 => code - 0x363 + 18,
        0x483..=0x488 => code - 0x483 + 31,
        0x592..=0x596 => code - 0x592 + 36,
        0x597..=0x59a => code - 0x597 + 40,
        0x59c..=0x5a2 => code - 0x59c + 43,
        0x5a8..=0x5aa => code - 0x5a8 + 49,
        0x5ab..=0x5ad => code - 0x5ab + 51,
        0x5af..=0x5b0 => code - 0x5af + 53,
        0x5c4..=0x5c5 => code - 0x5c4 + 54,
        0x610..=0x618 => code - 0x610 + 55,
        0x657..=0x65c => code - 0x657 + 63,
        0x65d..=0x65f => code - 0x65d + 68,
        0x6d6..=0x6dd => code - 0x6d6 + 70,
        0x6df..=0x6e3 => code - 0x6df + 77,
        0x6e4..=0x6e5 => code - 0x6e4 + 81,
        0x6e7..=0x6e9 => code - 0x6e7 + 82,
        0x6eb..=0x6ed => code - 0x6eb + 84,
        0x730..=0x731 => code - 0x730 + 86,
        0x732..=0x734 => code - 0x732 + 87,
        0x735..=0x737 => code - 0x735 + 89,
        0x73a..=0x73b => code - 0x73a + 91,
        0x73d..=0x73e => code - 0x73d + 92,
        0x73f..=0x742 => code - 0x73f + 93,
        0x743..=0x744 => code - 0x743 + 96,
        0x745..=0x746 => code - 0x745 + 97,
        0x747..=0x748 => code - 0x747 + 98,
        0x749..=0x74b => code - 0x749 + 99,
        0x7eb..=0x7f2 => code - 0x7eb + 101,
        0x7f3..=0x7f4 => code - 0x7f3 + 108,
        0x816..=0x81a => code - 0x816 + 109,
        0x81b..=0x824 => code - 0x81b + 113,
        0x825..=0x828 => code - 0x825 + 122,
        0x829..=0x82e => code - 0x829 + 125,
        0x951..=0x952 => code - 0x951 + 130,
        0x953..=0x955 => code - 0x953 + 131,
        0xf82..=0xf84 => code - 0xf82 + 133,
        0xf86..=0xf88 => code - 0xf86 + 135,
        0x135d..=0x1360 => code - 0x135d + 137,
        0x17dd..=0x17de => code - 0x17dd + 140,
        0x193a..=0x193b => code - 0x193a + 141,
        0x1a17..=0x1a18 => code - 0x1a17 + 142,
        0x1a75..=0x1a7d => code - 0x1a75 + 143,
        0x1b6b..=0x1b6c => code - 0x1b6b + 151,
        0x1b6d..=0x1b74 => code - 0x1b6d + 152,
        0x1cd0..=0x1cd3 => code - 0x1cd0 + 159,
        0x1cda..=0x1cdc => code - 0x1cda + 162,
        0x1ce0..=0x1ce1 => code - 0x1ce0 + 164,
        0x1dc0..=0x1dc2 => code - 0x1dc0 + 165,
        0x1dc3..=0x1dca => code - 0x1dc3 + 167,
        0x1dcb..=0x1dcd => code - 0x1dcb + 174,
        0x1dd1..=0x1de7 => code - 0x1dd1 + 176,
        0x1dfe..=0x1dff => code - 0x1dfe + 198,
        0x20d0..=0x20d2 => code - 0x20d0 + 199,
        0x20d4..=0x20d8 => code - 0x20d4 + 201,
        0x20db..=0x20dd => code - 0x20db + 205,
        0x20e1..=0x20e2 => code - 0x20e1 + 207,
        0x20e7..=0x20e8 => code - 0x20e7 + 208,
        0x20e9..=0x20ea => code - 0x20e9 + 209,
        0x20f0..=0x20f1 => code - 0x20f0 + 210,
        0x2cef..=0x2cf2 => code - 0x2cef + 211,
        0x2de0..=0x2e00 => code - 0x2de0 + 214,
        0xa66f..=0xa670 => code - 0xa66f + 246,
        0xa67c..=0xa67e => code - 0xa67c + 247,
        0xa6f0..=0xa6f2 => code - 0xa6f0 + 249,
        0xa8e0..=0xa8f2 => code - 0xa8e0 + 251,
        0xaab0..=0xaab1 => code - 0xaab0 + 269,
        0xaab2..=0xaab4 => code - 0xaab2 + 270,
        0xaab7..=0xaab9 => code - 0xaab7 + 272,
        0xaabe..=0xaac0 => code - 0xaabe + 274,
        0xaac1..=0xaac2 => code - 0xaac1 + 276,
        0xfe20..=0xfe27 => code - 0xfe20 + 277,
        0x10a0f..=0x10a10 => code - 0x10a0f + 284,
        0x10a38..=0x10a39 => code - 0x10a38 + 285,
        0x1d185..=0x1d18a => code - 0x1d185 + 286,
        0x1d1aa..=0x1d1ae => code - 0x1d1aa + 291,
        0x1d242..=0x1d245 => code - 0x1d242 + 295,
        _ => return None,
    };
    if num > 0 { Some((num - 1) as usize) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_delete_lowercase_keeps_image_data() {
        // OpenTUI/opencode places an image once, then deletes the placement with
        // `d=i,i=N,p=P` on every relayout before placing it again. A lowercase selector
        // must keep the pixel data or the later `a=p` fails with ENOENT.
        let mut state = GraphicsState::new();
        let transmit = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,i=1,q=2;AAAAAA==").unwrap();
        state.process_command(transmit, Point::default(), 10.0, 20.0);

        let place = GraphicsCommand::parse(b"a=p,i=1,p=7,c=2,r=1,q=2").unwrap();
        state.process_command(place, Point::default(), 10.0, 20.0);
        assert_eq!(state.placements().len(), 1);

        let delete = GraphicsCommand::parse(b"a=d,d=i,i=1,p=7,q=2").unwrap();
        state.process_command(delete, Point::default(), 10.0, 20.0);
        assert!(state.images().contains_key(&1), "d=i must keep the image data");
        assert_eq!(state.placements().len(), 0);

        let replace = GraphicsCommand::parse(b"a=p,i=1,p=7,c=2,r=1,q=2").unwrap();
        state.process_command(replace, Point::default(), 10.0, 20.0);
        assert_eq!(state.placements().len(), 1, "a=p after d=i must place again");

        let free = GraphicsCommand::parse(b"a=d,d=I,i=1,q=2").unwrap();
        state.process_command(free, Point::default(), 10.0, 20.0);
        assert!(!state.images().contains_key(&1), "d=I must free the image");
        assert_eq!(state.placements().len(), 0);
    }

    #[test]
    fn test_same_placement_id_replaces() {
        let mut state = GraphicsState::new();
        let transmit = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,i=1,q=2;AAAAAA==").unwrap();
        state.process_command(transmit, Point::default(), 10.0, 20.0);

        let first = GraphicsCommand::parse(b"a=p,i=1,p=7,c=2,r=1,q=2").unwrap();
        state.process_command(first, Point::new(Line(0), Column(0)), 10.0, 20.0);
        let moved = GraphicsCommand::parse(b"a=p,i=1,p=7,c=2,r=1,q=2").unwrap();
        state.process_command(moved, Point::new(Line(5), Column(3)), 10.0, 20.0);

        assert_eq!(state.placements().len(), 1, "same (image id, placement id) must replace");
        assert_eq!(state.placements()[0].line, Line(5));
        assert_eq!(state.placements()[0].column, Column(3));
    }

    #[test]
    fn test_delete_all_lowercase_keeps_images() {
        let mut state = GraphicsState::new();
        let transmit = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,i=1,q=2;AAAAAA==").unwrap();
        state.process_command(transmit, Point::default(), 10.0, 20.0);
        let place = GraphicsCommand::parse(b"a=p,i=1,p=7,c=2,r=1,q=2").unwrap();
        state.process_command(place, Point::default(), 10.0, 20.0);

        let clear = GraphicsCommand::parse(b"a=d,d=a,q=2").unwrap();
        state.process_command(clear, Point::default(), 10.0, 20.0);
        assert!(state.images().contains_key(&1));
        assert_eq!(state.placements().len(), 0);
    }

    #[test]
    fn test_decode_png_16bit() {
        // 2x1 RGBA 16-bit: red + half-transparent green, big-endian samples.
        let mut png_data = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_data, 2, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Sixteen);
            let mut w = enc.write_header().unwrap();
            let samples: [u16; 8] = [0xFFFF, 0, 0, 0xFFFF, 0, 0xFFFF, 0, 0x8000];
            let mut be = Vec::with_capacity(16);
            for s in samples {
                be.extend_from_slice(&s.to_be_bytes());
            }
            w.write_image_data(&be).unwrap();
        }
        let (w, h, rgba) = decode_png(png_data).expect("16-bit PNG must decode");
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba.len(), 8);
        // high byte of each 16-bit sample
        assert_eq!(&rgba, &[255, 0, 0, 255, 0, 255, 0, 128]);
    }

    #[test]
    fn test_delete_visible_and_cell_selectors() {
        let mut state = GraphicsState::new();
        for id in 1..=2u32 {
            let transmit =
                GraphicsCommand::parse(format!("a=t,f=32,s=1,v=1,i={id},q=2;AAAAAA==").as_bytes())
                    .unwrap();
            state.process_command(transmit, Point::default(), 10.0, 20.0);
        }
        let visible = GraphicsCommand::parse(b"a=p,i=1,p=1,c=2,r=2,q=2").unwrap();
        state.process_command(visible, Point::new(Line(1), Column(1)), 10.0, 20.0);
        let scrolled = GraphicsCommand::parse(b"a=p,i=2,p=1,c=2,r=2,q=2").unwrap();
        state.process_command(scrolled, Point::new(Line(15), Column(1)), 10.0, 20.0);

        state.set_viewport(0, 10);
        let delete_visible = GraphicsCommand::parse(b"a=d,d=a,q=2").unwrap();
        state.process_command(delete_visible, Point::default(), 10.0, 20.0);
        assert_eq!(state.placements().len(), 1, "only visible placement should be deleted");
        assert_eq!(state.placements()[0].image_id, 2);
        assert!(state.images().contains_key(&1), "lowercase delete keeps image data");

        // d=p deletes placements intersecting the 1-based cell specified by x,y.
        let delete_cell = GraphicsCommand::parse(b"a=d,d=p,x=2,y=16,q=2").unwrap();
        state.process_command(delete_cell, Point::default(), 10.0, 20.0);
        assert!(state.placements().is_empty());
    }

    #[test]
    fn test_virtual_placements_keyed_by_placement_id() {
        let mut state = GraphicsState::new();
        let transmit = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,i=1,q=2;AAAAAA==").unwrap();
        state.process_command(transmit, Point::default(), 10.0, 20.0);
        let place_a = GraphicsCommand::parse(b"a=p,i=1,p=3,c=2,r=1,U=1,q=2").unwrap();
        let place_b = GraphicsCommand::parse(b"a=p,i=1,p=4,c=4,r=2,U=1,q=2").unwrap();
        state.process_command(place_a, Point::default(), 10.0, 20.0);
        state.process_command(place_b, Point::default(), 10.0, 20.0);
        assert_eq!(state.virtual_placement(1, 3).unwrap().columns, 2);
        assert_eq!(state.virtual_placement(1, 4).unwrap().columns, 4);
        assert_eq!(state.virtual_placement(1, 0).unwrap().lines, 1);

        let delete_placement = GraphicsCommand::parse(b"a=d,d=p,i=1,p=3,q=2").unwrap();
        state.process_command(delete_placement, Point::default(), 10.0, 20.0);
        assert!(state.virtual_placement(1, 3).is_some(), "d=p must not affect virtual placements");

        let delete_image = GraphicsCommand::parse(b"a=d,d=i,i=1,p=4,q=2").unwrap();
        state.process_command(delete_image, Point::default(), 10.0, 20.0);
        assert!(state.virtual_placement(1, 4).is_none());
        assert!(state.virtual_placement(1, 3).is_some());
    }

    #[test]
    fn test_scroll_regions_and_clear() {
        let mut state = GraphicsState::new();
        for id in 1..=2u32 {
            let transmit =
                GraphicsCommand::parse(format!("a=t,f=32,s=1,v=1,i={id},q=2;AAAAAA==").as_bytes())
                    .unwrap();
            state.process_command(transmit, Point::default(), 10.0, 20.0);
        }
        let in_region = GraphicsCommand::parse(b"a=p,i=1,p=1,c=1,r=2,q=2").unwrap();
        state.process_command(in_region, Point::new(Line(5), Column(0)), 10.0, 20.0);
        let outside = GraphicsCommand::parse(b"a=p,i=2,p=1,c=1,r=2,q=2").unwrap();
        state.process_command(outside, Point::new(Line(10), Column(0)), 10.0, 20.0);

        state.scroll_up(Line(0), Line(8), 1, false);
        assert_eq!(state.placements()[0].line, Line(4));
        assert_eq!(state.placements()[1].line, Line(10));

        state.scroll_down(Line(0), Line(8), 1, false);
        assert_eq!(state.placements()[0].line, Line(5));
        assert_eq!(state.placements()[1].line, Line(10));

        state.clear();
        assert!(state.images().is_empty());
        assert!(state.placements().is_empty());
        assert!(state.virtual_placements().is_empty());
        assert_eq!(state.total_pixels_bytes, 0);
    }

    #[test]
    fn test_placement_visible_with_negative_viewport_line() {
        let mut p = ImagePlacement {
            image_id: 1,
            placement_id: 0,
            line: Line(-2),
            column: Column(0),
            columns: 4,
            lines: 5,
            z_index: 0,
            src_x: 0,
            src_y: 0,
            src_w: 0,
            src_h: 0,
            cell_x_offset: 0,
            cell_y_offset: 0,
            parent_image_id: 0,
            parent_placement_id: 0,
            rel_h: 0,
            rel_v: 0,
        };
        assert!(placement_visible(&p, 0, 24), "partially visible above viewport");
        p.line = Line(-5);
        assert!(!placement_visible(&p, 0, 24));
        p.line = Line(20);
        assert!(placement_visible(&p, 0, 24), "partially visible below viewport");
        p.line = Line(24);
        assert!(!placement_visible(&p, 0, 24));
        p.line = Line(0);
        assert!(placement_visible(&p, 10, 24));
    }

    #[test]
    fn test_file_medium_path_checks() {
        assert!(is_sensitive_path(Path::new("/proc/self/environ")));
        assert!(is_sensitive_path(Path::new("/sys/kernel/notes")));
        assert!(is_sensitive_path(Path::new("/dev/zero")));
        assert!(!is_sensitive_path(Path::new("/dev/shm/image.png")));
        assert!(!is_sensitive_path(Path::new("/tmp/image.png")));
        assert!(temp_file_deletable(Path::new("/tmp/tty-graphics-protocol-1.png")));
        assert!(!temp_file_deletable(Path::new("/tmp/image.png")));
        assert!(!temp_file_deletable(Path::new("/home/user/tty-graphics-protocol.png")));
    }

    #[test]
    fn test_decode_png_low_bit_grayscale() {
        let mut png_data = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_data, 2, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::One);
            let mut w = enc.write_header().unwrap();
            // 2 pixels: black (0), white (1), packed MSB first.
            w.write_image_data(&[0b0100_0000]).unwrap();
        }
        let (w, h, rgba) = decode_png(png_data).expect("1-bit grayscale PNG must decode");
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![0, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn test_parse_kitty_command() {
        let cmd = GraphicsCommand::parse(b"a=T,f=100,s=20,v=30,c=2,r=3;AAAA").unwrap();
        assert_eq!(cmd.action, Some(Action::TransmitAndDisplay));
        assert_eq!(cmd.format, Some(Format::Png));
        assert_eq!(cmd.width, 20);
        assert_eq!(cmd.height, 30);
        assert_eq!(cmd.columns, 2);
        assert_eq!(cmd.lines, 3);
        assert_eq!(cmd.payload, b"AAAA");
    }

    #[test]
    fn test_stream_interceptor() {
        let mut parser = GraphicsStreamParser::new();
        let mut text = Vec::new();
        let mut graphics = Vec::new();

        let input = b"Hello\x1b_Ga=q,i=42;AAAA\x1b\\World";
        parser.advance(input, |item| match item {
            GraphicsStreamItem::Text(t) => text.extend_from_slice(t),
            GraphicsStreamItem::Graphics(g) => graphics.push(g),
            GraphicsStreamItem::Osc9(_) | GraphicsStreamItem::Osc99(_) => {},
        });

        assert_eq!(text, b"HelloWorld");
        assert_eq!(graphics.len(), 1);
        assert_eq!(graphics[0], b"a=q,i=42;AAAA");
    }

    #[test]
    fn test_diacritic_to_num() {
        assert_eq!(diacritic_to_num(0x305), Some(0)); // 1st diacritic is 0-based 0
        assert_eq!(diacritic_to_num(0x30d), Some(1));
        assert_eq!(diacritic_to_num(0x30e), Some(2));
        assert_eq!(diacritic_to_num(0x310), Some(3));
        assert_eq!(diacritic_to_num(0x1d245), Some(297));
        assert_eq!(diacritic_to_num(0x41), None); // Not a diacritic
    }

    #[test]
    fn test_virtual_placement_parsing() {
        let cmd = GraphicsCommand::parse(b"a=T,f=100,s=20,v=30,c=10,r=5,U=1;AAAA").unwrap();
        assert_eq!(cmd.action, Some(Action::TransmitAndDisplay));
        assert!(cmd.unicode_placement);
        assert_eq!(cmd.columns, 10);
        assert_eq!(cmd.lines, 5);
    }

    #[test]
    fn test_image_versioning_and_deletion() {
        let mut state = GraphicsState::new();
        // 1x1 RGBA red pixel base64: /wAA/w== -> [255, 0, 0, 255]
        let cmd1 = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,i=1,q=0;/wAA/w==").unwrap();
        let (rep1, _) = state.process_command(cmd1, Point::default(), 10.0, 20.0);
        assert_eq!(rep1, Some("\x1b_Gi=1;OK\x1b\\".to_string()));
        let ver1 = state.images().get(&1).unwrap().version;
        assert_eq!(ver1, 1);

        // Transmit again with same id=1 (new image content: 4 zero bytes RGBA)
        let cmd2 = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,i=1,q=0;AAAAAA==").unwrap();
        let _ = state.process_command(cmd2, Point::default(), 10.0, 20.0);
        let ver2 = state.images().get(&1).unwrap().version;
        assert_eq!(ver2, 2);
        assert!(ver2 > ver1);

        // Put virtual placement
        let cmd_put = GraphicsCommand::parse(b"a=p,i=1,c=5,r=5,U=1").unwrap();
        let _ = state.process_command(cmd_put, Point::default(), 10.0, 20.0);
        assert!(state.virtual_placements().contains_key(&(1, 0)));

        // Delete all placements: virtual placements keep the image data alive.
        let cmd_del = GraphicsCommand::parse(b"a=d,d=A").unwrap();
        let _ = state.process_command(cmd_del, Point::default(), 10.0, 20.0);
        assert!(state.images().contains_key(&1));
        assert!(state.placements().is_empty());
        assert!(state.virtual_placements().contains_key(&(1, 0)));

        // Deleting by image id frees the image and its virtual placements.
        let cmd_del_id = GraphicsCommand::parse(b"a=d,d=I,i=1").unwrap();
        let _ = state.process_command(cmd_del_id, Point::default(), 10.0, 20.0);
        assert!(state.images().is_empty());
        assert!(state.virtual_placements().is_empty());
    }

    #[test]
    fn test_premultiply_alpha() {
        let mut pixels = vec![
            255, 100, 50, 255, // opaque: unchanged
            200, 150, 100, 0, // fully transparent: RGB zeroed
            255, 128, 0, 128, // semi-transparent: rounded premultiply
        ];
        premultiply_alpha(&mut pixels);
        assert_eq!(
            pixels,
            vec![
                255, 100, 50, 255,
                0, 0, 0, 0,
                128, 64, 0, 128,
            ]
        );
    }

    #[cfg(target_family = "unix")]
    #[test]
    fn test_file_medium_rejects_fifo_without_blocking() {
        use std::ffi::CString;

        let path = std::env::temp_dir().join(format!(
            "shdk_alacritty_fifo_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        let rc = unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed");

        let payload = Base64.encode(path.to_str().unwrap().as_bytes());
        let raw_cmd = format!("a=t,t=f,f=100,i=1;{payload}");
        let cmd = GraphicsCommand::parse(raw_cmd.as_bytes()).unwrap();
        let res = decode_payload(&cmd, None);
        let _ = std::fs::remove_file(&path);

        assert!(res.is_err(), "FIFO file medium must fail immediately without blocking");
    }

    #[test]
    fn test_stream_parser_split_and_edge_cases() {
        // Split across every possible byte boundary (ESC, _, G, payload, ESC, \, BEL).
        let input = b"A\x1b_Ga=t;XY\x1b\\B\x1b_Zhi\x1b_Ga=q;1\x1b2\x07C\x1b_Gunterm";
        let mut parser = GraphicsStreamParser::new();
        let mut text = Vec::new();
        let mut graphics = Vec::new();
        for b in input {
            parser.advance(std::slice::from_ref(b), |item| match item {
                GraphicsStreamItem::Text(t) => text.extend_from_slice(t),
                GraphicsStreamItem::Graphics(g) => graphics.push(g),
                GraphicsStreamItem::Osc9(_) | GraphicsStreamItem::Osc99(_) => {},
            });
        }
        assert_eq!(text, b"AB\x1b_ZhiC");
        assert_eq!(graphics.len(), 2);
        assert_eq!(graphics[0], b"a=t;XY");
        // Embedded ESC followed by non-backslash stays inside payload until BEL.
        assert_eq!(graphics[1], b"a=q;1\x1b2");
    }

    #[test]
    fn test_memory_cap_evicts_oldest_unreferenced_only() {
        let mut state = GraphicsState::new();
        // 1x1 RGBA = 4 bytes; cap = 8 bytes.
        state.set_memory_limit(8);

        // Image 1: referenced by placement (pinned).
        let c1 = GraphicsCommand::parse(b"a=T,f=32,s=1,v=1,i=1,q=2;/wAA/w==").unwrap();
        state.process_command(c1, Point::default(), 10.0, 20.0);
        // Image 2: unreferenced.
        let c2 = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,i=2,q=2;AAAAAA==").unwrap();
        state.process_command(c2, Point::default(), 10.0, 20.0);
        // Image 3: triggers cap (12 > 8 bytes); image 2 must be evicted, image 1 kept.
        let c3 = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,i=3,q=2;AAAAAA==").unwrap();
        state.process_command(c3, Point::default(), 10.0, 20.0);

        assert!(state.images().contains_key(&1), "referenced image must stay");
        assert!(!state.images().contains_key(&2), "oldest unreferenced image must evict");
        assert!(state.images().contains_key(&3), "newest image must stay");
    }

    #[test]
    fn test_subcell_offset_and_virtual_z_index() {
        let mut state = GraphicsState::new();
        let c = GraphicsCommand::parse(b"a=T,f=32,s=1,v=1,i=1,X=5,Y=7,z=-3,q=2;/wAA/w==").unwrap();
        state.process_command(c, Point::default(), 10.0, 20.0);
        assert_eq!(state.placements()[0].cell_x_offset, 5);
        assert_eq!(state.placements()[0].cell_y_offset, 7);
        assert_eq!(state.placements()[0].z_index, -3);

        let v = GraphicsCommand::parse(b"a=p,i=1,p=9,c=2,r=2,U=1,z=-5,q=2").unwrap();
        state.process_command(v, Point::default(), 10.0, 20.0);
        assert_eq!(state.virtual_placement(1, 9).unwrap().z_index, -5);
    }

    #[test]
    fn test_file_offset_and_size() {
        let path = std::env::temp_dir().join(format!(
            "shdk_alacritty_offset_test_{}.bin",
            std::process::id()
        ));
        // 3 garbage prefix bytes, 4 RGBA bytes, 2 trailing bytes.
        std::fs::write(&path, [1u8, 2, 3, 10, 20, 30, 255, 99, 98]).unwrap();
        let payload = Base64.encode(path.to_str().unwrap().as_bytes());
        let raw = format!("a=t,t=f,f=32,s=1,v=1,O=3,S=4,i=1;{payload}");
        let cmd = GraphicsCommand::parse(raw.as_bytes()).unwrap();
        let res = decode_payload(&cmd, None);
        let _ = std::fs::remove_file(&path);

        let (w, h, pixels) = res.expect("file offset/size read must succeed");
        assert_eq!((w, h), (1, 1));
        assert_eq!(pixels, vec![10, 20, 30, 255]);
    }

    #[test]
    fn test_zlib_compression_and_unsupported() {
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&[255, 0, 128, 255], 6);
        let payload = Base64.encode(&compressed);
        let raw = format!("a=t,f=32,s=1,v=1,o=z,i=1,q=0;{payload}");
        let cmd = GraphicsCommand::parse(raw.as_bytes()).unwrap();
        let mut state = GraphicsState::new();
        let (reply, _) = state.process_command(cmd, Point::default(), 10.0, 20.0);
        assert_eq!(reply.as_deref(), Some("\x1b_Gi=1;OK\x1b\\"));
        assert_eq!(state.images().get(&1).unwrap().pixels.as_ref(), &[255, 0, 128, 255]);

        let bad = GraphicsCommand::parse(b"a=t,f=32,s=1,v=1,o=x,i=2,q=0;AAAAAA==").unwrap();
        let (bad_reply, _) = state.process_command(bad, Point::default(), 10.0, 20.0);
        assert!(bad_reply.unwrap().contains("EINVAL"));
    }

    #[test]
    fn test_query_validation_feature_query_and_image_number() {
        let mut state = GraphicsState::new();

        // Valid query does not store image.
        let ok_q = GraphicsCommand::parse(b"a=q,i=10,f=32,s=1,v=1;/wAA/w==").unwrap();
        let (rep, _) = state.process_command(ok_q, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=10;OK\x1b\\"));
        assert!(state.images().is_empty());

        // Invalid query returns EINVAL.
        let bad_q = GraphicsCommand::parse(b"a=q,i=11,f=32,s=10,v=10;AA==").unwrap();
        let (rep, _) = state.process_command(bad_q, Point::default(), 10.0, 20.0);
        assert!(rep.unwrap().starts_with("\x1b_Gi=11;EINVAL:"));

        // Feature query echoes only supported keys.
        let feat_q = GraphicsCommand::parse(b"a=q,i=12,e=T,U=1,o=z,f=100,t=s,Z=9").unwrap();
        let (rep, _) = state.process_command(feat_q, Point::default(), 10.0, 20.0);
        let rep = rep.unwrap();
        assert_eq!(rep, "\x1b_Gi=12,e=T,U=1,o=z,f=100,t=s;OK\x1b\\");

        // Action e=f (animation frame transfer) is now supported.
        let feat_f = GraphicsCommand::parse(b"a=q,i=13,e=f,U=1").unwrap();
        let (rep, _) = state.process_command(feat_f, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=13,e=f,U=1;OK\x1b\\"));

        // Unknown action omits e=.
        let unsup = GraphicsCommand::parse(b"a=q,i=14,e=Z,U=1").unwrap();
        let (rep, _) = state.process_command(unsup, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=14;OK\x1b\\"));

        // Image number I= is echoed alongside assigned i= id.
        let num_cmd = GraphicsCommand::parse(b"a=t,I=42,f=32,s=1,v=1,q=0;/wAA/w==").unwrap();
        let (rep, _) = state.process_command(num_cmd, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=1,I=42;OK\x1b\\"));
    }

    #[test]
    fn test_indexed_formats_and_transient_eviction() {
        let mut state = GraphicsState::new();
        // f=8: 2 pixels: ANSI index 9 (bright red) and index 10 (bright green).
        let p8 = Base64.encode([9u8, 10]);
        let cmd8 = GraphicsCommand::parse(format!("a=t,i=1,f=8,s=2,v=1,q=2;{p8}").as_bytes()).unwrap();
        state.process_command(cmd8, Point::default(), 10.0, 20.0);
        assert_eq!(
            state.images().get(&1).unwrap().pixels.as_ref(),
            &[255, 0, 0, 255, 0, 255, 0, 255]
        );

        // f=16: 1 pixel: index 12 (bright blue) with alpha 128 (premultiplied).
        let p16 = Base64.encode([12u8, 128]);
        let cmd16 =
            GraphicsCommand::parse(format!("a=t,i=2,f=16,s=1,v=1,q=2;{p16}").as_bytes()).unwrap();
        state.process_command(cmd16, Point::default(), 10.0, 20.0);
        let px = state.images().get(&2).unwrap().pixels.as_ref();
        assert_eq!(px[3], 128);
        assert!(px[2] > px[0]);

        // N=1 transient image is evicted before older persistent unreferenced image.
        let mut ev = GraphicsState::new();
        ev.set_memory_limit(8);
        let persist = GraphicsCommand::parse(b"a=t,i=1,f=32,s=1,v=1,q=2;/wAA/w==").unwrap();
        let temp = GraphicsCommand::parse(b"a=t,i=2,f=32,s=1,v=1,N=1,q=2;AAAAAA==").unwrap();
        let newer = GraphicsCommand::parse(b"a=t,i=3,f=32,s=1,v=1,q=2;AAAAAA==").unwrap();
        ev.process_command(persist, Point::default(), 10.0, 20.0);
        ev.process_command(temp, Point::default(), 10.0, 20.0);
        ev.process_command(newer, Point::default(), 10.0, 20.0);
        assert!(ev.images().contains_key(&1));
        assert!(!ev.images().contains_key(&2), "transient image must evict first");
        assert!(ev.images().contains_key(&3));
    }

    #[test]
    fn test_animation_frames_compose_advance_and_delete() {
        let mut state = GraphicsState::new();
        // Frame 1: 1x1 red.
        let f1 = GraphicsCommand::parse(b"a=t,i=1,f=32,s=1,v=1,q=2;/wAA/w==").unwrap();
        state.process_command(f1, Point::default(), 10.0, 20.0);

        // Frame 2: 1x1 green with 50ms gap.
        let green = Base64.encode([0u8, 255, 0, 255]);
        let f2 = GraphicsCommand::parse(
            format!("a=f,i=1,f=32,s=1,v=1,z=50,X=1,q=0;{green}").as_bytes(),
        )
        .unwrap();
        let (rep, _) = state.process_command(f2, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=1,r=2;OK\x1b\\"));
        assert_eq!(state.images().get(&1).unwrap().frame_count(), 2);

        // Compose frame 2 over frame 1 (overwrite C=1).
        let comp = GraphicsCommand::parse(b"a=c,i=1,r=2,c=1,w=1,h=1,C=1,q=2").unwrap();
        state.process_command(comp, Point::default(), 10.0, 20.0);
        assert_eq!(state.images().get(&1).unwrap().pixels.as_ref(), &[0, 255, 0, 255]);

        // Start animation looping infinitely and advance past deadline.
        let start = GraphicsCommand::parse(b"a=a,i=1,s=3,v=1,q=2").unwrap();
        state.process_command(start, Point::default(), 10.0, 20.0);
        assert!(state.has_running_animations());
        let future = Instant::now() + Duration::from_secs(1);
        let wait = state.advance_animations(future);
        assert!(wait.is_some());
        assert_eq!(state.images().get(&1).unwrap().current_frame_idx, 1);

        // Delete frame 2.
        let del = GraphicsCommand::parse(b"a=d,d=f,i=1,r=2,q=2").unwrap();
        state.process_command(del, Point::default(), 10.0, 20.0);
        assert_eq!(state.images().get(&1).unwrap().frame_count(), 1);
        assert_eq!(state.images().get(&1).unwrap().current_frame_idx, 0);
        assert!(!state.has_running_animations());
    }

    #[test]
    fn test_indexed_formats_use_active_theme_palette() {
        let mut palette = default_graphics_palette();
        palette[1] = [0xaa, 0x22, 0x33]; // custom theme red
        palette[248] = [0x1e, 0x1e, 0x2e]; // custom theme bg (e.g., Catppuccin)
        palette[249] = [0xcd, 0xd6, 0xf4]; // custom theme fg

        let mut state = GraphicsState::new();
        state.set_palette(Arc::new(palette));

        let payload = Base64.encode([1u8, 248, 249]);
        let cmd =
            GraphicsCommand::parse(format!("a=t,i=1,f=8,s=3,v=1,q=2;{payload}").as_bytes()).unwrap();
        state.process_command(cmd, Point::default(), 10.0, 20.0);
        assert_eq!(
            state.images().get(&1).unwrap().pixels.as_ref(),
            &[
                0xaa, 0x22, 0x33, 255, // index 1
                0x1e, 0x1e, 0x2e, 255, // index 248 (bg)
                0xcd, 0xd6, 0xf4, 255, // index 249 (fg)
            ]
        );

        // Verify decode_command_payload_with_palette uses passed palette for f=16 too.
        let p16 = Base64.encode([248u8, 255]);
        let c16 =
            GraphicsCommand::parse(format!("a=f,i=1,f=16,s=1,v=1,q=0;{p16}").as_bytes()).unwrap();
        assert!(!should_decode_async(&c16), "tiny raw frame stays sync");
        let decoded = decode_command_payload_with_palette(&c16, Some(&palette)).unwrap();
        assert_eq!(decoded.pixels, vec![0x1e, 0x1e, 0x2e, 255]);
    }

    #[test]
    fn test_async_frame_decode_eligibility_and_apply() {
        let mut state = GraphicsState::new();
        let root = GraphicsCommand::parse(b"a=t,i=1,f=32,s=1,v=1,q=2;/wAA/w==").unwrap();
        state.process_command(root, Point::default(), 10.0, 20.0);

        // Empty payload a=f must stay synchronous.
        let empty_f = GraphicsCommand::parse(b"a=f,i=1,c=1,z=30,q=0").unwrap();
        assert!(!should_decode_async(&empty_f));

        // Zlib-compressed or PNG a=f must be eligible for off-thread decoding.
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&[0, 255, 0, 255], 6);
        let payload = Base64.encode(&compressed);
        let async_f =
            GraphicsCommand::parse(format!("a=f,i=1,f=32,s=1,v=1,o=z,z=50,X=1,q=0;{payload}").as_bytes())
                .unwrap();
        assert!(should_decode_async(&async_f));

        // Apply pre-decoded result via apply_decoded_command (the exact async completion path).
        let decoded = decode_command_payload(&async_f);
        let (reply, advance) =
            state.apply_decoded_command(async_f, decoded, Point::default(), 10.0, 20.0);
        assert_eq!(reply.as_deref(), Some("\x1b_Gi=1,r=2;OK\x1b\\"));
        assert!(advance.is_none());
        assert_eq!(state.images().get(&1).unwrap().frame_count(), 2);
        assert_eq!(state.images().get(&1).unwrap().frames[0].pixels.as_ref(), &[0, 255, 0, 255]);
    }

    #[test]
    fn test_relative_placements_chain_scroll_delete_and_errors() {
        let mut state = GraphicsState::new();
        for id in 1..=12u32 {
            let tx =
                GraphicsCommand::parse(format!("a=t,i={id},f=32,s=1,v=1,q=2;/wAA/w==").as_bytes())
                    .unwrap();
            state.process_command(tx, Point::default(), 10.0, 20.0);
        }

        // Feature query echoes P, Q, H, V.
        let fq = GraphicsCommand::parse(b"a=q,i=1,e=p,P=1,Q=1,H=2,V=-1").unwrap();
        let (rep, _) = state.process_command(fq, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=1,e=p,P=1,Q=1,H=2,V=-1;OK\x1b\\"));

        // Missing parent -> ENOPARENT.
        let missing = GraphicsCommand::parse(b"a=p,i=2,p=1,P=99,Q=1,H=1,V=1,q=0").unwrap();
        let (rep, _) = state.process_command(missing, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=2;ENOPARENT\x1b\\"));

        // Root parent at (5, 10).
        let root = GraphicsCommand::parse(b"a=p,i=1,p=1,c=2,r=2,q=2").unwrap();
        state.process_command(root, Point::new(Line(5), Column(10)), 10.0, 20.0);

        // Self-cycle -> ECYCLE.
        let self_cyc = GraphicsCommand::parse(b"a=p,i=1,p=1,P=1,Q=1,q=0").unwrap();
        let (rep, _) = state.process_command(self_cyc, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=1;ECYCLE\x1b\\"));

        // Child of (1, 1) offset by H=-3, V=4 -> (9, 7); must not advance cursor.
        let child = GraphicsCommand::parse(b"a=p,i=2,p=1,P=1,Q=1,H=-3,V=4,c=1,r=1,q=0").unwrap();
        let (rep, advance) = state.process_command(child, Point::new(Line(0), Column(0)), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=2;OK\x1b\\"));
        assert!(advance.is_none());
        let child_p = state.placements().iter().find(|p| p.image_id == 2).unwrap();
        assert_eq!((child_p.line, child_p.column), (Line(9), Column(7)));

        // Grandchild of (2, 1) offset by H=2, V=-1 -> (8, 9).
        let grand = GraphicsCommand::parse(b"a=p,i=3,p=1,P=2,Q=1,H=2,V=-1,c=1,r=1,q=2").unwrap();
        state.process_command(grand, Point::default(), 10.0, 20.0);
        let grand_p = state.placements().iter().find(|p| p.image_id == 3).unwrap();
        assert_eq!((grand_p.line, grand_p.column), (Line(8), Column(9)));

        // Cycle through existing chain (1,1) -> (3,1) -> (2,1) -> (1,1) -> ECYCLE.
        let cyc = GraphicsCommand::parse(b"a=p,i=1,p=1,P=3,Q=1,q=0").unwrap();
        let (rep, _) = state.process_command(cyc, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=1;ECYCLE\x1b\\"));

        // Scroll region containing root (lines 0..8) moves root and BOTH descendants even
        // though descendants sit below line 8.
        state.scroll_up(Line(0), Line(8), 2, false);
        assert_eq!(state.placements().iter().find(|p| p.image_id == 1).unwrap().line, Line(3));
        assert_eq!(state.placements().iter().find(|p| p.image_id == 2).unwrap().line, Line(7));
        assert_eq!(state.placements().iter().find(|p| p.image_id == 3).unwrap().line, Line(6));

        // Exceeding MAX_RELATIVE_PLACEMENT_DEPTH returns ETOODEEP.
        let mut prev_id = 3u32;
        for next_id in 4..=9u32 {
            let link = GraphicsCommand::parse(
                format!("a=p,i={next_id},p=1,P={prev_id},Q=1,H=0,V=0,c=1,r=1,q=0").as_bytes(),
            )
            .unwrap();
            let (rep, _) = state.process_command(link, Point::default(), 10.0, 20.0);
            assert_eq!(rep.as_deref(), Some(format!("\x1b_Gi={next_id};OK\x1b\\").as_str()));
            prev_id = next_id;
        }
        // Depth 9 (root 1 -> 2 -> 3 -> 4 -> 5 -> 6 -> 7 -> 8 -> 9 -> 10) must fail with ETOODEEP.
        let too_deep = GraphicsCommand::parse(b"a=p,i=10,p=1,P=9,Q=1,c=1,r=1,q=0").unwrap();
        let (rep, _) = state.process_command(too_deep, Point::default(), 10.0, 20.0);
        assert_eq!(rep.as_deref(), Some("\x1b_Gi=10;ETOODEEP\x1b\\"));

        // Deleting root placement cascades to all descendants and frees images when uppercase.
        let del = GraphicsCommand::parse(b"a=d,d=I,i=1,p=1,q=2").unwrap();
        state.process_command(del, Point::default(), 10.0, 20.0);
        assert!(state.placements().is_empty());
        assert!(!state.images().contains_key(&1));
        assert!(!state.images().contains_key(&2));
        assert!(!state.images().contains_key(&3));

        // Relative placement anchored to a virtual placement resolves against PlaceholderTile.
        let vp = GraphicsCommand::parse(b"a=p,i=11,p=5,c=2,r=2,U=1,q=2").unwrap();
        state.process_command(vp, Point::default(), 10.0, 20.0);
        let rel_v = GraphicsCommand::parse(b"a=p,i=12,p=1,P=11,Q=5,H=3,V=-2,c=1,r=1,q=2").unwrap();
        state.process_command(rel_v, Point::default(), 10.0, 20.0);
        let tile = PlaceholderTile {
            point: Point::new(6, Column(8)),
            image_id: 11,
            placement_id: 5,
            row: 1,
            col: 1,
        };
        let p12 = state.placements().iter().find(|p| p.image_id == 12).unwrap();
        // Virtual origin is (6-1, 8-1) = (5, 7); + (V=-2, H=3) = (3, 10).
        assert_eq!(state.placement_viewport_origin(p12, 0, &[tile]), Some((3, 10)));

        // Deleting virtual parent cascades to its relative child.
        let del_v = GraphicsCommand::parse(b"a=d,d=I,i=11,p=5,q=2").unwrap();
        state.process_command(del_v, Point::default(), 10.0, 20.0);
        assert!(state.placements().is_empty());
    }

    #[test]
    fn test_stream_parser_intercepts_osc9_and_osc99_only() {
        let input = b"hi\x1b]0;title\x07\x1b]90;other\x07\x1b]9;done\x07\x1b]99;i=1;yo\x1b\\end";
        let mut parser = GraphicsStreamParser::new();
        let mut text = Vec::new();
        let mut osc9 = Vec::new();
        let mut osc99 = Vec::new();
        for b in input {
            parser.advance(std::slice::from_ref(b), |item| match item {
                GraphicsStreamItem::Text(t) => text.extend_from_slice(t),
                GraphicsStreamItem::Graphics(_) => {},
                GraphicsStreamItem::Osc9(p) => osc9.push(p),
                GraphicsStreamItem::Osc99(p) => osc99.push(p),
            });
        }
        assert_eq!(text, b"hi\x1b]0;title\x07\x1b]90;other\x07end");
        assert_eq!(osc9, vec![b"done".to_vec()]);
        assert_eq!(osc99, vec![b"i=1;yo".to_vec()]);
    }

    #[test]
    fn test_is_empty_and_animation_poll() {
        let mut state = GraphicsState::new();
        assert!(state.is_empty());

        let f1 = GraphicsCommand::parse(b"a=t,i=1,f=32,s=1,v=1,q=2;/wAA/w==").unwrap();
        state.process_command(f1, Point::default(), 10.0, 20.0);
        assert!(!state.is_empty());

        let green = Base64.encode([0u8, 255, 0, 255]);
        let f2 = GraphicsCommand::parse(
            format!("a=f,i=1,f=32,s=1,v=1,z=5000,X=1,q=2;{green}").as_bytes(),
        )
        .unwrap();
        state.process_command(f2, Point::default(), 10.0, 20.0);
        let start = GraphicsCommand::parse(b"a=a,i=1,s=3,v=1,q=2").unwrap();
        state.process_command(start, Point::default(), 10.0, 20.0);

        let (needs_advance, wait) = state.animation_poll(Instant::now());
        assert!(!needs_advance, "animation deadline has not elapsed yet");
        assert!(wait.is_some());

        let (needs_advance, _) = state.animation_poll(Instant::now() + Duration::from_secs(10));
        assert!(needs_advance, "animation deadline has elapsed");

        state.clear();
        assert!(state.is_empty());
    }
}
