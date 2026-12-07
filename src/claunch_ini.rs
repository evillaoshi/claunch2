//! Importer for the original CLaunch `CLaunch.ini` configuration.
//!
//! The real CLaunch.ini repeats `[Btn000]...` inside every `[PageNNN]` section,
//! so sections are kept in order instead of being merged by name.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::config::{AppConfig, ItemConfig, PageConfig};

type Section = (String, HashMap<String, String>);

pub fn import(path: &Path, base: &AppConfig) -> Result<AppConfig, String> {
    let text = read_ini(path)?;
    let sections = parse_ini(&text);

    let mut config = base.clone();
    if let Some(general) = find(&sections, "general") {
        if let Some(caption) = value(general, "caption")
            && !caption.trim().is_empty()
        {
            config.caption = caption.trim().to_string();
        }
        if let Some(hide_delay) = value(general, "hidedelay")
            && let Ok(ms) = hide_delay.trim().parse::<u64>()
        {
            config.hide_delay_ms = ms.clamp(50, 10_000);
        }
    }

    let page_count = find(&sections, "pages")
        .and_then(|page| value(page, "count"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut pages = Vec::new();
    for page_index in 0..page_count {
        let page_name = format!("page{page_index:03}");
        let Some(page_pos) = sections.iter().position(|(name, _)| *name == page_name) else {
            continue;
        };
        let page_data = &sections[page_pos].1;
        let name = value(page_data, "name")
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Page {}", page_index + 1));
        let count = value(page_data, "count")
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let mut items = Vec::new();
        for (section_name, section_data) in &sections[page_pos + 1..] {
            if section_name.starts_with("page") {
                break;
            }
            if !section_name.starts_with("btn") {
                continue;
            }
            if items.len() >= count {
                break;
            }
            if let Some(item) = parse_button(section_data) {
                items.push(item);
            }
        }
        pages.push(PageConfig { name, items });
    }

    if !pages.is_empty() {
        config.pages = pages;
    }
    Ok(config)
}

fn parse_button(section: &HashMap<String, String>) -> Option<ItemConfig> {
    let label = value(section, "name")
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_string();
    let file = value(section, "file")
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let args = value(section, "parameter")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let working_dir = value(section, "directory")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let kind = value(section, "type")
        .and_then(|value| u32::from_str_radix(value.trim(), 16).ok());
    let command = if file.is_empty() {
        special_command(kind)
    } else {
        Some(file.clone())
    }?;

    Some(ItemConfig {
        label,
        command,
        enabled: true,
        icon: if file.is_empty() { None } else { Some(file) },
        tint: None,
        args,
        working_dir,
    })
}

fn special_command(kind: Option<u32>) -> Option<String> {
    match kind {
        Some(0x00082011) => Some("shell:MyComputerFolder".to_string()),
        Some(0x00082003) => Some("control.exe".to_string()),
        Some(0x00082005) => Some("shell:Personal".to_string()),
        Some(0x0000200A) => Some("shell:RecycleBinFolder".to_string()),
        Some(0x00014065) => Some(
            "rundll32.exe user32.dll,UpdatePerUserSystemParameters".to_string(),
        ),
        Some(0x00004068) => Some("shutdown.exe /i".to_string()),
        _ => None,
    }
}

fn read_ini(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|err| format!("读取 {} 失败: {err}", path.display()))?;
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        Ok(String::from_utf16_lossy(&units))
    } else {
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }
}

fn parse_ini(text: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut current: Option<usize> = None;
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim().to_ascii_lowercase();
            sections.push((name, HashMap::new()));
            current = Some(sections.len() - 1);
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && let Some(index) = current
        {
            sections[index]
                .1
                .insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    sections
}

fn find<'a>(sections: &'a [Section], name: &str) -> Option<&'a HashMap<String, String>> {
    sections
        .iter()
        .find(|(section, _)| section == name)
        .map(|(_, values)| values)
}

fn value<'a>(section: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    section.get(key).map(String::as_str)
}
