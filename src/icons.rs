//! Icon theme lookup (breeze-dark, breeze, hicolor, then /usr/share/pixmaps)
//! and loading into egui textures. A name can also be an absolute path or a
//! file:// URL (notification images); pictures that are not square are cut
//! to their middle. Only the rows on screen ask for icons, so
//! each is found and decoded the first time it shows, then kept.

use std::collections::HashMap;
use std::path::PathBuf;

const THEMES: [&str; 3] = ["breeze-dark", "breeze", "hicolor"];
/// Pixels the icons are decoded at (drawn at 30 logical px).
const SIZE: u32 = 64;

/// A theme folder with the size of its icons (Scalable ones count as best).
struct Dir {
    path: PathBuf,
    /// Distance from the wanted size; 0 for scalable.
    distance: u32,
}

pub struct Icons {
    dirs: Vec<Dir>,
    cache: HashMap<String, Option<egui::TextureHandle>>,
}

impl Default for Icons {
    fn default() -> Self {
        Self::new()
    }
}

impl Icons {
    pub fn new() -> Self {
        let home = std::env::var("HOME").unwrap_or_default();
        let bases = [PathBuf::from(&home).join(".local/share/icons"), PathBuf::from("/usr/share/icons")];
        let mut dirs = Vec::new();
        for theme in THEMES {
            // A theme's index.theme may be in one base only (hicolor has
            // none in ~/.local/share/icons), and it applies to all of them.
            let Some(index) = bases.iter().find_map(|b| std::fs::read_to_string(b.join(theme).join("index.theme")).ok()) else {
                continue;
            };
            let folders = theme_folders(&index);
            let mut theme_dirs = Vec::new();
            for base in &bases {
                let root = base.join(theme);
                if root.is_dir() {
                    theme_dirs.extend(folders.iter().map(|(sub, distance)| Dir { path: root.join(sub), distance: *distance }));
                }
            }
            // Within a theme, the closest size first; themes stay in order.
            theme_dirs.sort_by_key(|d| d.distance);
            dirs.extend(theme_dirs);
        }
        dirs.push(Dir { path: PathBuf::from("/usr/share/pixmaps"), distance: 0 });
        Self { dirs, cache: HashMap::new() }
    }

    pub fn get(&mut self, ctx: &egui::Context, name: &str) -> Option<egui::TextureHandle> {
        if let Some(found) = self.cache.get(name) {
            return found.clone();
        }
        let texture = self.find(name).and_then(|path| load(&path)).map(|image| ctx.load_texture(name, image, egui::TextureOptions::LINEAR));
        self.cache.insert(name.to_owned(), texture.clone());
        texture
    }

    /// Like `get`, also looking in `extra` (a tray item's IconThemePath:
    /// icons right in it, or in an icon theme layout under it) first.
    pub fn get_with_path(&mut self, ctx: &egui::Context, name: &str, extra: &std::path::Path) -> Option<egui::TextureHandle> {
        let key = format!("{}\0{name}", extra.display());
        if let Some(found) = self.cache.get(&key) {
            return found.clone();
        }
        let texture = find_under(extra, name, 4)
            .or_else(|| self.find(name))
            .and_then(|path| load(&path))
            .map(|image| ctx.load_texture(name, image, egui::TextureOptions::LINEAR));
        self.cache.insert(key, texture.clone());
        texture
    }

    fn find(&self, name: &str) -> Option<PathBuf> {
        if name.is_empty() {
            return None;
        }
        let name = name.strip_prefix("file://").unwrap_or(name);
        if name.starts_with('/') {
            return Some(PathBuf::from(name));
        }
        for dir in &self.dirs {
            for ext in ["svg", "png"] {
                let path = dir.path.join(format!("{name}.{ext}"));
                if path.is_file() {
                    return Some(path);
                }
            }
        }
        None
    }
}

/// `name`.svg or .png in `dir` or its folders, `depth` levels down.
fn find_under(dir: &std::path::Path, name: &str, depth: u32) -> Option<PathBuf> {
    if name.is_empty() || !dir.is_dir() {
        return None;
    }
    for ext in ["svg", "png"] {
        let path = dir.join(format!("{name}.{ext}"));
        if path.is_file() {
            return Some(path);
        }
    }
    if depth == 0 {
        return None;
    }
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    subdirs.sort();
    subdirs.iter().find_map(|d| find_under(d, name, depth - 1))
}

/// The `Directories=` of an index.theme, with how far each is from SIZE.
fn theme_folders(index: &str) -> Vec<(String, u32)> {
    let mut folders = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    let mut size = 0u32;
    let mut scalable = false;
    let finish = |current: &Option<String>, size: u32, scalable: bool, folders: &mut Vec<(String, u32)>| {
        if let Some(sub) = current {
            folders.push((sub.clone(), if scalable { 0 } else { size.abs_diff(SIZE) + 1 }));
        }
    };
    for line in index.lines() {
        let line = line.trim();
        if let Some(list) = line.strip_prefix("Directories=") {
            names = list.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        } else if line.starts_with('[') {
            finish(&current, size, scalable, &mut folders);
            let section = line.trim_matches(|c| c == '[' || c == ']').to_owned();
            current = names.contains(&section).then_some(section);
            size = 0;
            scalable = false;
        } else if let Some(v) = line.strip_prefix("Size=") {
            size = v.parse().unwrap_or(0);
        } else if line == "Type=Scalable" {
            scalable = true;
        }
    }
    finish(&current, size, scalable, &mut folders);
    folders
}

fn load(path: &PathBuf) -> Option<egui::ColorImage> {
    let bytes = std::fs::read(path).ok()?;
    if path.extension().is_some_and(|e| e == "svg" || e == "svgz") {
        let tree = resvg::usvg::Tree::from_data(&bytes, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(SIZE, SIZE)?;
        let size = tree.size();
        let scale = SIZE as f32 / size.width().max(size.height());
        // Not square: centered, like the cropped bitmaps.
        let dx = (SIZE as f32 - size.width() * scale) / 2.0;
        let dy = (SIZE as f32 - size.height() * scale) / 2.0;
        let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy);
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        Some(egui::ColorImage::from_rgba_premultiplied([SIZE as usize, SIZE as usize], pixmap.data()))
    } else {
        let image = image::load_from_memory(&bytes).ok()?.into_rgba8();
        // Not square (album art, screenshots): the middle, not squeezed.
        let side = image.width().min(image.height());
        let image = image::imageops::crop_imm(&image, (image.width() - side) / 2, (image.height() - side) / 2, side, side).to_image();
        let image = image::imageops::resize(&image, SIZE, SIZE, image::imageops::FilterType::Triangle);
        Some(egui::ColorImage::from_rgba_unmultiplied([SIZE as usize, SIZE as usize], image.as_raw()))
    }
}
