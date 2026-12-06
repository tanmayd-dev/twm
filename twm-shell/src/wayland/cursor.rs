//! Crisp 24x24 anti-aliased cursor sprites and Smithay cursor element builder.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                surface::render_elements_from_surface_tree,
                Kind,
            },
            gles::GlesRenderer,
        },
    },
    input::pointer::{CursorIcon, CursorImageAttributes, CursorImageStatus},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{IsAlive, Logical, Point, Transform},
    wayland::compositor,
};
use std::{collections::HashMap, sync::Mutex};

use super::drm::SurfaceElement;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CursorGlyph {
    Arrow,
    Hand,
    Text,
    Crosshair,
    Move,
    ResizeNs,
    ResizeEw,
    ResizeNwse,
    ResizeNesw,
}

impl CursorGlyph {
    fn from_icon(icon: CursorIcon) -> Self {
        match icon {
            CursorIcon::Pointer => Self::Hand,
            CursorIcon::Text | CursorIcon::VerticalText => Self::Text,
            CursorIcon::Crosshair | CursorIcon::Cell => Self::Crosshair,
            CursorIcon::Move | CursorIcon::AllScroll | CursorIcon::Grab | CursorIcon::Grabbing => {
                Self::Move
            }
            CursorIcon::NResize | CursorIcon::SResize | CursorIcon::NsResize => Self::ResizeNs,
            CursorIcon::EResize | CursorIcon::WResize | CursorIcon::EwResize => Self::ResizeEw,
            CursorIcon::NwResize | CursorIcon::SeResize | CursorIcon::NwseResize => {
                Self::ResizeNwse
            }
            CursorIcon::NeResize | CursorIcon::SwResize | CursorIcon::NeswResize => {
                Self::ResizeNesw
            }
            _ => Self::Arrow,
        }
    }

    fn bitmap_and_hotspot(self) -> (&'static [&'static str], (i32, i32)) {
        match self {
            Self::Arrow => (
                &[
                    "XX......................",
                    "X#X.....................",
                    "X##X....................",
                    "X###X...................",
                    "X####X..................",
                    "X#####X.................",
                    "X######X................",
                    "X#######X...............",
                    "X########X..............",
                    "X#########X.............",
                    "X##########X............",
                    "X###########X...........",
                    "X############X..........",
                    "X#######XXXXXX..........",
                    "X####X##X...............",
                    "X###X.X##X..............",
                    "X##X..X##X..............",
                    "X#X....X##X.............",
                    "XX.....X##X.............",
                    "........X##X............",
                    "........XXXX............",
                    "........................",
                    "........................",
                    "........................",
                ],
                (0, 0),
            ),
            Self::Hand => (
                &[
                    ".......XXX..............",
                    "......X###X.............",
                    "......X###X.............",
                    "......X###X.............",
                    "......X###XXX...........",
                    "......X###X##XXX........",
                    "......X###X##X##XXX.....",
                    "..XXX.X###X##X##X##X....",
                    ".X###XX###X##X##X##X....",
                    ".X###XX###X##X##X##X....",
                    "..X################X....",
                    "..X################X....",
                    "...X###############X....",
                    "...X###############X....",
                    "....X#############X.....",
                    "....X#############X.....",
                    ".....X###########X......",
                    ".....X###########X......",
                    "......XXXXXXXXXXX.......",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                ],
                (7, 1),
            ),
            Self::Text => (
                &[
                    ".....XXXXX.XXXXX........",
                    ".....X###X.X###X........",
                    ".......XXX.XXX..........",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".........X#X............",
                    ".......XXX.XXX..........",
                    ".....X###X.X###X........",
                    ".....XXXXX.XXXXX........",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                ],
                (10, 10),
            ),
            Self::Crosshair => (
                &[
                    "..........XXX...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "XXXXXXXXXXX#XXXXXXXXXXX.",
                    "X#####################X.",
                    "XXXXXXXXXXX#XXXXXXXXXXX.",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........X#X...........",
                    "..........XXX...........",
                    "........................",
                ],
                (11, 11),
            ),
            Self::Move => (
                &[
                    "..........XX............",
                    ".........X##X...........",
                    "........X####X..........",
                    ".......X######X.........",
                    ".........X##X...........",
                    ".........X##X...........",
                    "....XX...X##X...XX......",
                    "...X#X...X##X...X#X.....",
                    "..X##XXXXX##XXXXX##X....",
                    ".X##################X...",
                    "X####################X..",
                    ".X##################X...",
                    "..X##XXXXX##XXXXX##X....",
                    "...X#X...X##X...X#X.....",
                    "....XX...X##X...XX......",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".......X######X.........",
                    "........X####X..........",
                    ".........X##X...........",
                    "..........XX............",
                    "........................",
                    "........................",
                    "........................",
                ],
                (10, 10),
            ),
            Self::ResizeNs => (
                &[
                    "..........XX............",
                    ".........X##X...........",
                    "........X####X..........",
                    ".......X######X.........",
                    "......X########X........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    ".........X##X...........",
                    "......X########X........",
                    ".......X######X.........",
                    "........X####X..........",
                    ".........X##X...........",
                    "..........XX............",
                    "........................",
                    "........................",
                    "........................",
                ],
                (10, 10),
            ),
            Self::ResizeEw => (
                &[
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "....XX............XX....",
                    "...X#X............X#X...",
                    "..X##X............X##X..",
                    ".X###XXXXXXXXXXXXXX###X.",
                    "X######################X",
                    ".X###XXXXXXXXXXXXXX###X.",
                    "..X##X............X##X..",
                    "...X#X............X#X...",
                    "....XX............XX....",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                    "........................",
                ],
                (11, 9),
            ),
            Self::ResizeNwse => (
                &[
                    "XXXXXXXX................",
                    "X######X................",
                    "X#####X.................",
                    "X####X..................",
                    "X###X#X.................",
                    "X##X.X#X................",
                    "X#X...X#X...............",
                    "XX.....X#X..............",
                    "........X#X.............",
                    ".........X#X............",
                    "..........X#X...........",
                    "...........X#X..........",
                    "............X#X.........",
                    ".............X#X........",
                    "..............X#X....XX.",
                    "...............X#X..X#X.",
                    "................X#XX##X.",
                    ".................X####X.",
                    "..................X###X.",
                    ".................X####X.",
                    "................X#####X.",
                    "................XXXXXXX.",
                    "........................",
                    "........................",
                ],
                (10, 10),
            ),
            Self::ResizeNesw => (
                &[
                    "................XXXXXXXX",
                    "................X######X",
                    ".................X#####X",
                    "..................X####X",
                    ".................X#X###X",
                    "................X#X.X##X",
                    "...............X#X...X#X",
                    "..............X#X.....XX",
                    ".............X#X........",
                    "............X#X.........",
                    "...........X#X..........",
                    "..........X#X...........",
                    ".........X#X............",
                    "........X#X.............",
                    ".XX....X#X..............",
                    ".X#X..X#X...............",
                    ".X##XX#X................",
                    ".X####X.................",
                    ".X###X..................",
                    ".X####X.................",
                    ".X#####X................",
                    ".XXXXXXX................",
                    "........................",
                    "........................",
                ],
                (12, 10),
            ),
        }
    }
}

fn build_cursor_rgba(rows: &[&str]) -> (i32, i32, Vec<u8>) {
    let height = rows.len() as i32;
    let width = rows.first().map(|r| r.len()).unwrap_or(24) as i32;
    let w = width as usize;
    let h = height as usize;
    let mut rgba = vec![0u8; w * h * 4];

    // Pass 1: soft drop shadow offset by (+1, +1)
    for (y, row) in rows.iter().enumerate() {
        for (x, ch) in row.bytes().enumerate() {
            if ch == b'X' || ch == b'#' {
                let sx = x + 1;
                let sy = y + 1;
                if sx < w && sy < h {
                    let idx = (sy * w + sx) * 4;
                    rgba[idx..idx + 4].copy_from_slice(&[8, 10, 16, 96]);
                }
            }
        }
    }

    // Pass 2: crisp outline + bright fill
    for (y, row) in rows.iter().enumerate() {
        for (x, ch) in row.bytes().enumerate() {
            let idx = (y * w + x) * 4;
            match ch {
                b'X' => rgba[idx..idx + 4].copy_from_slice(&[18, 20, 30, 255]),
                b'#' => rgba[idx..idx + 4].copy_from_slice(&[246, 248, 255, 255]),
                _ => {}
            }
        }
    }
    (width, height, rgba)
}

pub(crate) struct CursorCache {
    buffers: HashMap<CursorGlyph, (MemoryRenderBuffer, Point<i32, Logical>)>,
}

impl CursorCache {
    pub fn new() -> Self {
        Self {
            buffers: HashMap::new(),
        }
    }

    fn named_buffer(&mut self, icon: CursorIcon) -> (&MemoryRenderBuffer, Point<i32, Logical>) {
        let glyph = CursorGlyph::from_icon(icon);
        let entry = self.buffers.entry(glyph).or_insert_with(|| {
            let (rows, (hx, hy)) = glyph.bitmap_and_hotspot();
            let (width, height, rgba) = build_cursor_rgba(rows);
            let buf = MemoryRenderBuffer::from_slice(
                &rgba,
                Fourcc::Abgr8888,
                (width, height),
                1,
                Transform::Normal,
                None,
            );
            (buf, (hx, hy).into())
        });
        (&entry.0, entry.1)
    }

    pub(crate) fn render_cursor(
        &mut self,
        renderer: &mut GlesRenderer,
        status: &mut CursorImageStatus,
        pointer: Point<f64, Logical>,
    ) -> Vec<SurfaceElement> {
        let px = pointer.x.round() as i32;
        let py = pointer.y.round() as i32;

        if let CursorImageStatus::Surface(surface) = status {
            if !surface.alive() {
                *status = CursorImageStatus::default_named();
            } else {
                let hotspot = surface_hotspot(surface);
                return render_elements_from_surface_tree::<GlesRenderer, SurfaceElement>(
                    renderer,
                    surface,
                    (px - hotspot.x, py - hotspot.y),
                    1.0,
                    1.0,
                    Kind::Cursor,
                );
            }
        }

        match status {
            CursorImageStatus::Hidden => Vec::new(),
            CursorImageStatus::Named(icon) => {
                let (buffer, hotspot) = self.named_buffer(*icon);
                match MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    ((px - hotspot.x) as f64, (py - hotspot.y) as f64),
                    buffer,
                    None,
                    None,
                    None,
                    Kind::Cursor,
                ) {
                    Ok(element) => vec![SurfaceElement::Memory(element)],
                    Err(_) => Vec::new(),
                }
            }
            CursorImageStatus::Surface(_) => Vec::new(),
        }
    }
}

fn surface_hotspot(surface: &WlSurface) -> Point<i32, Logical> {
    compositor::with_states(surface, |states| {
        states
            .data_map
            .get::<Mutex<CursorImageAttributes>>()
            .and_then(|attrs| attrs.lock().ok())
            .map(|attrs| attrs.hotspot)
            .unwrap_or_default()
    })
}
