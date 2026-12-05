//! Built-in crisp RGBA cursor sprites and Smithay cursor element builder.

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
                    "X...............",
                    "XX..............",
                    "X#X.............",
                    "X##X............",
                    "X###X...........",
                    "X####X..........",
                    "X#####X.........",
                    "X######X........",
                    "X#######X.......",
                    "X########X......",
                    "X#####XXXXX.....",
                    "X##X##X.........",
                    "X#X.X##X........",
                    "XX..X##X........",
                    "X....X##X.......",
                    ".....XXXX.......",
                ],
                (0, 0),
            ),
            Self::Hand => (
                &[
                    ".....XX.........",
                    "....X##X........",
                    "....X##X........",
                    "....X##X.XX.....",
                    "....X##XX##XX...",
                    "..XXX##XX##X#X..",
                    ".X##X##XX##X#X..",
                    ".X##X##XX##X#X..",
                    ".X###########X..",
                    "..X##########X..",
                    "..X##########X..",
                    "...X########X...",
                    "...X########X...",
                    "....X######X....",
                    "....XXXXXXXX....",
                    "................",
                ],
                (5, 1),
            ),
            Self::Text => (
                &[
                    "....XXX.XXX.....",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    "....XXX.XXX.....",
                    "................",
                ],
                (7, 7),
            ),
            Self::Crosshair => (
                &[
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    "......X#X.......",
                    "XXXXXX###XXXXXX.",
                    "......X#X.......",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    ".......X........",
                    "................",
                ],
                (7, 7),
            ),
            Self::Move => (
                &[
                    ".......X........",
                    "......X#X.......",
                    ".....X###X......",
                    ".......X........",
                    "..X....X....X...",
                    ".X#X...X...X#X..",
                    "X###XXXXXXX###X.",
                    ".X#X...X...X#X..",
                    "..X....X....X...",
                    ".......X........",
                    ".....X###X......",
                    "......X#X.......",
                    ".......X........",
                    "................",
                    "................",
                    "................",
                ],
                (7, 6),
            ),
            Self::ResizeNs => (
                &[
                    ".......X........",
                    "......X#X.......",
                    ".....X###X......",
                    "......X#X.......",
                    "......X#X.......",
                    "......X#X.......",
                    "......X#X.......",
                    "......X#X.......",
                    "......X#X.......",
                    "......X#X.......",
                    ".....X###X......",
                    "......X#X.......",
                    ".......X........",
                    "................",
                    "................",
                    "................",
                ],
                (7, 6),
            ),
            Self::ResizeEw => (
                &[
                    "................",
                    "................",
                    "................",
                    "...X........X...",
                    "..X#X......X#X..",
                    ".X###XXXXXX###X.",
                    "..X#X......X#X..",
                    "...X........X...",
                    "................",
                    "................",
                    "................",
                    "................",
                    "................",
                    "................",
                    "................",
                    "................",
                ],
                (7, 5),
            ),
            Self::ResizeNwse => (
                &[
                    "XXXXX...........",
                    "X###X...........",
                    "X##X............",
                    "X#X#X...........",
                    "X....X..........",
                    "......X.........",
                    ".......X........",
                    "........X.......",
                    ".........X...X..",
                    "..........X.#X..",
                    "...........X#X..",
                    "...........X#X..",
                    "..........XXXX..",
                    "................",
                    "................",
                    "................",
                ],
                (6, 6),
            ),
            Self::ResizeNesw => (
                &[
                    "...........XXXXX",
                    "...........X###X",
                    "............X##X",
                    "...........X#X#X",
                    "..........X....X",
                    ".........X......",
                    "........X.......",
                    ".......X........",
                    "..X...X.........",
                    "..X#.X..........",
                    "..X#X...........",
                    "..X#X...........",
                    "..XXXX..........",
                    "................",
                    "................",
                    "................",
                ],
                (7, 6),
            ),
        }
    }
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
            let height = rows.len() as i32;
            let width = rows.first().map(|r| r.len()).unwrap_or(16) as i32;
            let mut rgba = Vec::with_capacity((width * height * 4) as usize);
            for row in rows {
                for ch in row.bytes() {
                    match ch {
                        b'X' => rgba.extend_from_slice(&[18, 20, 28, 255]),
                        b'#' => rgba.extend_from_slice(&[246, 248, 255, 255]),
                        _ => rgba.extend_from_slice(&[0, 0, 0, 0]),
                    }
                }
            }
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
