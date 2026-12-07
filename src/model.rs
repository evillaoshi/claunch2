use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::RenderImage;

use crate::config::{AppConfig, ItemConfig};

#[derive(Clone)]
pub struct Item {
    pub label: String,
    pub command: String,
    pub enabled: bool,
    pub icon: Option<Arc<RenderImage>>,
    pub tint: u32,
    pub args: Option<String>,
    pub working_dir: Option<String>,
}


pub struct Page {
    pub name: String,
    pub items: Vec<Item>,
}

pub fn build_pages(config: &AppConfig) -> Vec<Page> {
    let windows_dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let system32 = windows_dir.join("System32");

    config
        .pages
        .iter()
        .map(|page| Page {
            name: page.name.clone(),
            items: page
                .items
                .iter()
                .map(|item| build_item(item, &system32))
                .collect(),
        })
        .collect()
}

fn build_item(item: &ItemConfig, system32: &Path) -> Item {
    Item {
        label: item.label.clone(),
        command: item.command.clone(),
        enabled: item.enabled,
        icon: resolve_icon(item, system32),
        tint: item.tint.unwrap_or(0x3a7bd5),
        args: item.args.clone(),
        working_dir: item.working_dir.clone(),
    }
}

fn resolve_icon(item: &ItemConfig, system32: &Path) -> Option<Arc<RenderImage>> {
    let icon = item.icon.as_deref().unwrap_or(&item.command);
    if icon.is_empty() || icon.contains("://") || icon.starts_with("ms-") {
        return None;
    }

    let candidate = PathBuf::from(icon);
    let path = if candidate.is_absolute() || candidate.components().count() > 1 {
        candidate
    } else {
        system32.join(candidate)
    };

    crate::platform::icons::load_icon(&path)
}
