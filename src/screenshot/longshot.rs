//! LumaShot-compatible long screenshot ("长截图").
//!
//! Ported from LumaShot's `capture/stitcher.cpp` + `longshot/session.cpp`,
//! adapted to claunch2's GPUI windows:
//! - `Stitcher`: row-signature voting, fixed header/footer detection, scrollbar
//!   detection, low-match pending/force, undo history and composition.
//! - Worker thread: auto scroll (WM_MOUSEWHEEL, SendInput fallback), settle
//!   detection, unchanged retry, low-match retries, manual fallback.
//! - Bar window: status + 自动/手动, 速度, 暂停/继续, 撤销, 取消, 完成 and
//!   problem actions (强制拼接/跳过/重试).
//! - Viewer window: composed long image, scroll/zoom/pan, copy/save/close.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, Styled, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, StatefulInteractiveElement, canvas, div, fill, point, px, rgba, size,
};
use image::Frame as ImageFrame;
use smallvec::SmallVec;

use crate::screenshot::capture::capture_virtual_desktop;

// ---------------------------------------------------------------------------
// Stitcher (port of capture/stitcher.cpp)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Frame {
    width: i32,
    height: i32,
    /// Packed 0xAARRGGBB pixels, row-major.
    pixels: Vec<u32>,
}

impl Frame {
    fn new(width: i32, height: i32) -> Self {
        Self { width, height, pixels: vec![0xFF00_0000; (width.max(0) as usize) * (height.max(0) as usize)] }
    }
    fn row(&self, y: i32) -> &[u32] {
        let w = self.width as usize;
        &self.pixels[y as usize * w..(y as usize + 1) * w]
    }
    fn row_mut(&mut self, y: i32) -> &mut [u32] {
        let w = self.width as usize;
        &mut self.pixels[y as usize * w..(y as usize + 1) * w]
    }
    fn to_bgra_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for &p in &self.pixels {
            out.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8, 0xFF]);
        }
        out
    }
}

#[derive(Clone, Copy)]
struct StitchOptions {
    guard: i32,
    max_height: i32,
    min_match: f64,
    min_overlap: i32,
    history: usize,
}

impl Default for StitchOptions {
    fn default() -> Self {
        Self { guard: 24, max_height: 30000, min_match: 0.82, min_overlap: 24, history: 32 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StitchStatus { First, Appended, Unchanged, NoOverlap, LowMatch, Limit, Mismatch }

#[derive(Clone, Copy)]
struct StitchResult {
    status: StitchStatus,
    shift: i32,
    match_ratio: f64,
    appended: i32,
}

impl Default for StitchResult {
    fn default() -> Self {
        Self { status: StitchStatus::Mismatch, shift: 0, match_ratio: 0.0, appended: 0 }
    }
}

#[derive(Clone)]
struct RowSignatures {
    hash: Vec<u64>,
    uniform: Vec<u8>,
    profile: Vec<[u8; 8]>,
}

fn luma(p: u32) -> i32 {
    ((((p >> 16) & 255) * 77 + ((p >> 8) & 255) * 150 + (p & 255) * 29) >> 8) as i32
}

fn frame_mean(f: &Frame) -> i64 {
    if f.pixels.is_empty() { return 0; }
    let sum: i64 = f.pixels.iter().map(|&p| luma(p) as i64).sum();
    sum / f.pixels.len() as i64
}

fn effective_guard(width: i32, guard: i32) -> i32 {
    guard.clamp(0, width / 6)
}

fn sign_rows(frame: &Frame, guard: i32) -> RowSignatures {
    let w = frame.width;
    let h = frame.height.max(0) as usize;
    let cw = (w - effective_guard(w, guard)).max(1);
    let mut s = RowSignatures {
        hash: vec![0; h],
        uniform: vec![0; h],
        profile: vec![[0; 8]; h],
    };
    for y in 0..h {
        let row = &frame.pixels[y as usize * w as usize..];
        let mut hash: u64 = 1469598103934665603;
        let first = row[0] & 0xFFFFFF;
        let mut uniform = true;
        let mut sum = [0i32; 8];
        let mut count = [0i32; 8];
        for x in 0..cw.max(0) as usize {
            let p = row[x] & 0xFFFFFF;
            hash = (hash ^ p as u64).wrapping_mul(1099511628211);
            uniform = uniform && p == first;
            let bin = (x * 8 / cw.max(1) as usize).min(7);
            sum[bin] += luma(p);
            count[bin] += 1;
        }
        s.hash[y] = hash;
        s.uniform[y] = u8::from(uniform);
        for i in 0..8 {
            s.profile[y][i] = if count[i] > 0 { (sum[i] / count[i]) as u8 } else { 0 };
        }
    }
    s
}

fn same_position_ratio(a: &RowSignatures, b: &RowSignatures) -> f64 {
    if a.hash.len() != b.hash.len() || a.hash.is_empty() {
        return 0.0;
    }
    let (mut considered, mut equal, mut all_equal) = (0usize, 0usize, 0usize);
    for y in 0..a.hash.len() {
        let same = a.hash[y] == b.hash[y];
        if same { all_equal += 1; }
        if a.uniform[y] != 0 && b.uniform[y] != 0 { continue; }
        considered += 1;
        if same { equal += 1; }
    }
    if considered == 0 {
        all_equal as f64 / a.hash.len() as f64
    } else {
        equal as f64 / considered as f64
    }
}

fn fixed_rows(a: &RowSignatures, b: &RowSignatures, from_top: bool) -> i32 {
    let h = a.hash.len() as i32;
    let limit = h / 3;
    let mut n = 0;
    while n < limit {
        let y = if from_top { n } else { h - 1 - n } as usize;
        if a.hash[y] != b.hash[y] { break; }
        n += 1;
    }
    let mut content = false;
    for i in 0..n {
        let idx = if from_top { i } else { h - 1 - i } as usize;
        if a.uniform[idx] == 0 { content = true; break; }
    }
    if content { n } else { 0 }
}

#[derive(Clone)]
struct HistoryEntry {
    content_rows: i32,
    header: i32,
    footer: i32,
    scrollbar: i32,
    last_shift: i32,
    seams_len: usize,
    last_frame: Frame,
    last_signatures: RowSignatures,
    suspect_from: i32,
    repaired: Vec<(i32, Vec<u32>)>,
}

#[derive(Clone)]
struct Pending {
    frame: Frame,
    signatures: RowSignatures,
    shift: i32,
    top: i32,
    bottom: i32,
    match_ratio: f64,
}

#[derive(Clone, Copy)]
struct Estimate {
    shift: i32,
    match_ratio: f64,
    fuzzy: bool,
    top: i32,
    bottom: i32,
    votes: i32,
}

struct Stitcher {
    options: StitchOptions,
    width: i32,
    frame_height: i32,
    guard: i32,
    content: Vec<u32>,
    content_rows: i32,
    footer: i32,
    header: i32,
    scrollbar: i32,
    last_shift: i32,
    suspect_from: i32,
    last: Option<Frame>,
    last_signatures: RowSignatures,
    seams: Vec<i32>,
    history: VecDeque<HistoryEntry>,
    pending: Option<Pending>,
}

impl Stitcher {
    fn new(options: StitchOptions) -> Self {
        Self {
            options,
            width: 0,
            frame_height: 0,
            guard: 0,
            content: Vec::new(),
            content_rows: 0,
            footer: -1,
            header: 0,
            scrollbar: 0,
            last_shift: 0,
            suspect_from: -1,
            last: None,
            last_signatures: RowSignatures { hash: vec![], uniform: vec![], profile: vec![] },
            seams: Vec::new(),
            history: VecDeque::new(),
            pending: None,
        }
    }
    fn started(&self) -> bool { self.width > 0 }
    fn footer_rows(&self) -> i32 { self.footer.max(0) }
    fn height(&self) -> i32 { self.content_rows + self.footer_rows() }
    fn segments(&self) -> i32 { if self.started() { self.seams.len() as i32 + 1 } else { 0 } }
    fn can_undo(&self) -> bool { !self.history.is_empty() }
    fn has_pending(&self) -> bool { self.pending.is_some() }
    fn pending_shift(&self) -> i32 { self.pending.as_ref().map(|p| p.shift).unwrap_or(0) }
    fn band_rows(&self) -> i32 { (self.frame_height - self.header - self.footer_rows()).max(0) }

    fn content_row(&self, y: i32) -> &[u32] {
        let w = self.width as usize;
        &self.content[y as usize * w..(y as usize + 1) * w]
    }
    fn content_row_mut(&mut self, y: i32) -> &mut [u32] {
        let w = self.width as usize;
        &mut self.content[y as usize * w..(y as usize + 1) * w]
    }
    fn write_content(&mut self, y: i32, source: &[u32], rows: i32) {
        let w = self.width as usize;
        let start = y as usize * w;
        let need = start + rows as usize * w;
        if self.content.len() < need { self.content.resize(need, 0); }
        self.content[start..start + rows as usize * w].copy_from_slice(&source[..rows as usize * w]);
    }
    fn truncate_content(&mut self, rows: i32) {
        let w = self.width as usize;
        self.content.truncate(rows.max(0) as usize * w);
    }

    fn match_ratio_with(&self, f: &RowSignatures, shift: i32, top: i32, bottom: i32) -> (f64, i32) {
        let end = self.frame_height - bottom - shift;
        let mut total = 0;
        let mut equal = 0;
        for y in top..end {
            let blank = f.uniform[y as usize] != 0
                && self.last_signatures.uniform[(y + shift) as usize] != 0;
            if blank && f.hash[y as usize] == self.last_signatures.hash[(y + shift) as usize] { continue; }
            total += 1;
            if f.hash[y as usize] == self.last_signatures.hash[(y + shift) as usize] { equal += 1; }
        }
        if total == 0 {
            (if end - top > 0 { 1.0 } else { 0.0 }, 0)
        } else {
            (equal as f64 / total as f64, total)
        }
    }

    fn profile_fixed_rows(&self, f: &RowSignatures, from_top: bool) -> i32 {
        let h = self.frame_height;
        let mut n = 0;
        while n < h / 3 {
            let y = if from_top { n } else { h - 1 - n } as usize;
            let mut err = 0;
            for i in 0..8 {
                err += (f.profile[y][i] as i32 - self.last_signatures.profile[y][i] as i32).abs();
            }
            if err > 8 { break; }
            n += 1;
        }
        n
    }

    fn find(&self, f: &RowSignatures, top: i32, bottom: i32, hint_in: i32) -> Estimate {
        let h = self.frame_height;
        let band_end = h - bottom;
        let max_shift = band_end - top - self.options.min_overlap;
        let mut best = Estimate { shift: 0, match_ratio: 0.0, fuzzy: false, top, bottom, votes: 0 };
        if max_shift < 1 { return best; }
        let mut hint = hint_in;
        if hint <= 0 {
            hint = if self.last_shift > 0 { self.last_shift } else { (band_end - top) / 2 };
        }
        let closer = |a: i32, b: i32| (a - hint).abs() < (b - hint).abs();
        // 1) Exact row-hash voting.
        let mut positions: HashMap<u64, Vec<i32>> = HashMap::new();
        for y in top..band_end {
            if self.last_signatures.uniform[y as usize] != 0 { continue; }
            let list = positions.entry(self.last_signatures.hash[y as usize]).or_default();
            if list.len() <= 8 { list.push(y); }
        }
        let mut votes = vec![0i32; (max_shift + 1).max(0) as usize];
        for y in top..band_end {
            if f.uniform[y as usize] != 0 { continue; }
            if let Some(list) = positions.get(&f.hash[y as usize]) {
                if list.len() > 8 { continue; }
                for &p in list {
                    let d = p - y;
                    if d >= 1 && d <= max_shift { votes[d as usize] += 1; }
                }
            }
        }
        let mut top_votes = 0;
        for d in 1..=max_shift {
            let v = votes[d as usize];
            if v > top_votes || (v == top_votes && v > 0 && closer(d, best.shift)) {
                top_votes = v;
                best.shift = d;
            }
        }
        best.votes = top_votes;
        if top_votes >= 3 {
            let (mut best_match, _) = self.match_ratio_with(f, best.shift, top, bottom);
            for d in 1..=max_shift {
                if d == best.shift || votes[d as usize] * 2 < top_votes { continue; }
                let (m, _) = self.match_ratio_with(f, d, top, bottom);
                if m > best_match + 1e-9 || (m > best_match - 1e-9 && closer(d, best.shift)) {
                    best_match = m;
                    best.shift = d;
                }
            }
            best.match_ratio = best_match;
            if best.match_ratio >= self.options.min_match { return best; }
        }
        // 2) Ambiguous content: every shift whose overlap agrees exactly.
        {
            let mut informative_rows = 0;
            for y in top..band_end {
                if f.uniform[y as usize] == 0 { informative_rows += 1; }
            }
            let needed = (self.options.min_overlap / 2).min(informative_rows);
            let mut matches = vec![-1.0f64; (max_shift + 1) as usize];
            let mut top_match = 0.0f64;
            for d in 1..=max_shift {
                let (m, informative) = self.match_ratio_with(f, d, top, bottom);
                if m < self.options.min_match || informative < needed { continue; }
                matches[d as usize] = m;
                if m > top_match { top_match = m; }
            }
            let mut shift = 0;
            for d in 1..=max_shift {
                if matches[d as usize] >= top_match - 0.02 && matches[d as usize] >= 0.0
                    && (shift == 0 || closer(d, shift)) {
                    shift = d;
                }
            }
            if shift != 0 {
                return Estimate { shift, match_ratio: matches[shift as usize], fuzzy: false, top, bottom, votes: top_votes };
            }
        }
        // 3) Coarse luminance profile matching.
        let ftop = top.max(self.profile_fixed_rows(f, true));
        let fbottom = bottom.max(self.profile_fixed_rows(f, false));
        let fband_end = h - fbottom;
        let fmax = fband_end - ftop - self.options.min_overlap;
        let (mut err_best, mut err_second) = (1e9f64, 1e9f64);
        let mut fuzzy_shift = 0;
        for d in 1..=fmax {
            let end = fband_end - d;
            let mut err = 0i64;
            let mut rows = 0;
            let mut informative = 0;
            for y in ftop..end {
                let a = &f.profile[y as usize];
                let bprof = &self.last_signatures.profile[(y + d) as usize];
                for i in 0..8 { err += (a[i] as i32 - bprof[i] as i32).abs() as i64; }
                rows += 1;
                if !(f.uniform[y as usize] != 0 && self.last_signatures.uniform[(y + d) as usize] != 0) {
                    informative += 1;
                }
            }
            if rows == 0 || informative < self.options.min_overlap / 2 { continue; }
            let e = err as f64 / (rows as f64 * 8.0);
            if e < err_best {
                if (d - fuzzy_shift).abs() > 2 { err_second = err_best; }
                err_best = e;
                fuzzy_shift = d;
            } else if e < err_second && (d - fuzzy_shift).abs() > 2 {
                err_second = e;
            }
        }
        if fuzzy_shift != 0 && err_best < 2.0 && err_second - err_best > 1.0 {
            let (mr, _) = self.match_ratio_with(f, fuzzy_shift, ftop, fbottom);
            return Estimate {
                shift: fuzzy_shift,
                match_ratio: mr.max(1.0 - err_best / 16.0),
                fuzzy: true,
                top: ftop,
                bottom: fbottom,
                votes: top_votes,
            };
        }
        // 4) A voted shift with a poor overlap is offered to the user.
        if best.shift != 0 && top_votes >= 8 { return best; }
        Estimate { shift: 0, match_ratio: 0.0, fuzzy: false, top, bottom, votes: top_votes }
    }

    fn evaluate(&self, signatures: &RowSignatures, hint: i32) -> (Estimate, StitchStatus) {
        let top = fixed_rows(&self.last_signatures, signatures, true);
        let bottom = fixed_rows(&self.last_signatures, signatures, false).max(self.footer_rows());
        let estimate = self.find(signatures, top, bottom, hint);
        let footer = if self.footer >= 0 { self.footer } else { estimate.bottom };
        let status = if estimate.shift <= 0
            || estimate.shift > self.frame_height - footer - estimate.top - self.options.min_overlap {
            StitchStatus::NoOverlap
        } else if estimate.match_ratio < self.options.min_match {
            StitchStatus::LowMatch
        } else {
            StitchStatus::Appended
        };
        (estimate, status)
    }

    fn add(&mut self, frame: &Frame, hint: i32) -> StitchResult {
        if frame.width <= 0 || frame.height <= 0 { return StitchResult::default(); }
        if !self.started() {
            self.width = frame.width;
            self.frame_height = frame.height;
            self.guard = effective_guard(self.width, self.options.guard);
            if self.frame_height > self.options.max_height {
                self.width = 0;
                self.frame_height = 0;
                return StitchResult { status: StitchStatus::Limit, ..Default::default() };
            }
            self.content.clear();
            self.write_content(0, &frame.pixels, self.frame_height);
            self.content_rows = self.frame_height;
            self.last = Some(frame.clone());
            self.last_signatures = sign_rows(frame, self.guard);
            return StitchResult { status: StitchStatus::First, shift: 0, match_ratio: 1.0, appended: self.frame_height };
        }
        if frame.width != self.width || frame.height != self.frame_height {
            return StitchResult { status: StitchStatus::Mismatch, ..Default::default() };
        }
        if self.height() >= self.options.max_height {
            return StitchResult { status: StitchStatus::Limit, ..Default::default() };
        }
        let signatures = sign_rows(frame, self.guard);
        let same = same_position_ratio(&self.last_signatures, &signatures);
        if same >= 0.97 {
            self.pending = None;
            if self.history.is_empty() && self.footer < 0 {
                let changed = self.last.as_ref().map(|l| l.pixels != frame.pixels).unwrap_or(false);
                if changed {
                    self.write_content(0, &frame.pixels, self.frame_height);
                }
            }
            self.last = Some(frame.clone());
            self.last_signatures = signatures;
            return StitchResult { status: StitchStatus::Unchanged, shift: 0, match_ratio: same, appended: 0 };
        }
        let (estimate, status) = self.evaluate(&signatures, hint);
        self.pending = None;
        if status == StitchStatus::NoOverlap {
            return StitchResult { status, shift: estimate.shift, match_ratio: if estimate.shift > 0 { estimate.match_ratio } else { 0.0 }, appended: 0 };
        }
        if status == StitchStatus::LowMatch {
            self.pending = Some(Pending { frame: frame.clone(), signatures, shift: estimate.shift, top: estimate.top, bottom: estimate.bottom, match_ratio: estimate.match_ratio });
            return StitchResult { status, shift: estimate.shift, match_ratio: estimate.match_ratio, appended: 0 };
        }
        let mut result = self.append(frame.clone(), signatures, estimate.shift, estimate.top, estimate.bottom, false);
        result.match_ratio = estimate.match_ratio;
        result
    }

    fn accept_pending(&mut self, fresh: Option<&Frame>, hint_in: i32) -> StitchResult {
        let Some(mut p) = self.pending.clone() else { return StitchResult::default(); };
        self.pending = None;
        if let Some(fresh) = fresh {
            if fresh.width == self.width && fresh.height == self.frame_height {
                let signatures = sign_rows(fresh, self.guard);
                if same_position_ratio(&self.last_signatures, &signatures) < 0.97 {
                    let (e, status) = self.evaluate(&signatures, if hint_in > 0 { hint_in } else { p.shift });
                    if status == StitchStatus::Appended {
                        let mut r = self.append(fresh.clone(), signatures, e.shift, e.top, e.bottom, false);
                        r.match_ratio = e.match_ratio;
                        return r;
                    }
                    if status == StitchStatus::LowMatch && e.match_ratio > p.match_ratio {
                        p = Pending { frame: fresh.clone(), signatures, shift: e.shift, top: e.top, bottom: e.bottom, match_ratio: e.match_ratio };
                    }
                }
            }
        }
        let mut result = self.append(p.frame, p.signatures, p.shift, p.top, p.bottom, true);
        result.match_ratio = p.match_ratio;
        result
    }

    fn append(&mut self, frame: Frame, signatures: RowSignatures, shift: i32, top: i32, bottom: i32, forced: bool) -> StitchResult {
        let h = self.frame_height;
        let w = self.width as usize;
        let previous_header = self.header;
        self.header = top;
        if self.footer < 0 {
            self.footer = bottom.min(h / 3);
            self.content_rows -= self.footer_rows();
        }
        // History is recorded after the first footer split, exactly where the
        // original calls Delta(previous_header), before content is appended.
        let mut entry = HistoryEntry {
            content_rows: self.content_rows,
            header: previous_header,
            footer: self.footer,
            scrollbar: self.scrollbar,
            last_shift: self.last_shift,
            seams_len: self.seams.len(),
            last_frame: self.last.as_ref().expect("last frame").clone(),
            last_signatures: self.last_signatures.clone(),
            suspect_from: self.suspect_from,
            repaired: Vec::new(),
        };
        let available = self.options.max_height - self.footer_rows() - self.content_rows;
        let mut status = StitchStatus::Appended;
        let mut rows = shift;
        if available <= 0 { return StitchResult { status: StitchStatus::Limit, shift, match_ratio: 0.0, appended: 0 }; }
        if rows > available {
            rows = available;
            status = StitchStatus::Limit;
        }
        if !forced { self.detect_scrollbar(&frame, shift, top, bottom); }
        if !forced && self.suspect_from >= 0 {
            // Repair rows that a previously forced segment took from a transient
            // overlay; the newer consistent capture wins.
            let band_end = h - self.footer_rows();
            let base = self.content_rows - band_end + shift;
            let cw = (self.width - self.scrollbar).max(1) as usize;
            for y in top.max(0)..(band_end - shift) {
                let c = base + y;
                if c < self.suspect_from || c >= self.content_rows { continue; }
                let src = frame.row(y)[..cw.min(w)].to_vec();
                if self.content_row(c)[..cw.min(w)] == src[..] { continue; }
                let old = self.content_row(c).to_vec();
                for (i, &v) in src.iter().enumerate() { self.content_row_mut(c)[i] = v; }
                entry.repaired.push((c, old));
            }
        }
        self.history.push_back(entry);
        while self.history.len() > self.options.history.max(1) { self.history.pop_front(); }
        self.suspect_from = if forced { self.content_rows } else { -1 };
        self.seams.push(self.content_rows);
        let first = h - self.footer_rows() - shift;
        let start = first as usize * w;
        let count = rows as usize * w;
        if start + count <= frame.pixels.len() {
            self.write_content(self.content_rows, &frame.pixels[start..start + count], rows);
        }
        self.content_rows += rows;
        self.last = Some(frame);
        self.last_signatures = signatures;
        self.last_shift = shift;
        StitchResult { status, shift, match_ratio: 1.0, appended: rows }
    }

    fn detect_scrollbar(&mut self, frame: &Frame, shift: i32, top: i32, bottom: i32) {
        let zone = self.guard.max((self.width / 6).min(32));
        let end = self.frame_height - bottom - shift;
        let rows = end - top;
        if zone <= 0 || rows <= 0 { return; }
        let last = match self.last.as_ref() { Some(l) => l.clone(), None => return };
        let w = self.width as usize;
        let mut agree = vec![0u8; rows as usize];
        let mut agreeing = 0;
        for y in top..end {
            let a = &frame.pixels[y as usize * w..y as usize * w + (w - zone as usize)];
            let b = &last.pixels[(y + shift) as usize * w..(y + shift) as usize * w + (w - zone as usize)];
            let same = a == b;
            agree[(y - top) as usize] = u8::from(same);
            if same { agreeing += 1; }
        }
        if agreeing <= 0 { return; }
        let threshold = (agreeing / 50).max(2);
        let mut leftmost = -1;
        let mut gap = 0;
        for x in ((self.width - zone)..self.width).rev() {
            let mut mismatches = 0;
            for y in top..end {
                if agree[(y - top) as usize] == 0 { continue; }
                let a = frame.pixels[y as usize * w + x as usize] & 0xFFFFFF;
                let b = last.pixels[(y + shift) as usize * w + x as usize] & 0xFFFFFF;
                if a != b { mismatches += 1; }
            }
            if mismatches > threshold {
                leftmost = x;
                gap = 0;
            } else if leftmost >= 0 {
                gap += 1;
                if gap > 2 { break; }
            } else if x < self.width - 3 {
                break;
            }
        }
        if leftmost >= 0 {
            self.scrollbar = self.scrollbar.max(self.width - leftmost);
        }
    }

    fn undo(&mut self) -> bool {
        let Some(entry) = self.history.pop_back() else { return false; };
        self.content_rows = entry.content_rows;
        self.truncate_content(self.content_rows);
        // Restore repaired rows so the restored delta-frame and content agree again.
        for (row, pixels) in entry.repaired.iter().rev() {
            if *row < self.content_rows {
                let w = self.width as usize;
                let start = *row as usize * w;
                if start + w <= self.content.len() {
                    self.content[start..start + w].copy_from_slice(pixels);
                }
            }
        }
        self.suspect_from = entry.suspect_from;
        self.last = Some(entry.last_frame);
        self.last_signatures = sign_rows(self.last.as_ref().unwrap(), self.guard);
        self.header = entry.header;
        self.footer = entry.footer;
        self.scrollbar = entry.scrollbar;
        self.last_shift = entry.last_shift;
        self.seams.truncate(entry.seams_len);
        self.pending = None;
        true
    }

    fn row(&self, y: i32) -> Option<Vec<u32>> {
        if y < 0 || y >= self.height() { return None; }
        let w = self.width;
        if y < self.content_rows {
            Some(self.content_row(y).to_vec())
        } else {
            let fy = self.frame_height - (self.height() - y);
            let last = self.last.as_ref()?;
            if fy < 0 || fy >= last.height { return None; }
            let mut row = last.row(fy).to_vec();
            row.truncate(w as usize);
            Some(row)
        }
    }

    fn compose(&mut self, crop_scrollbar: bool) -> Frame {
        if !self.started() { return Frame::new(0, 0); }
        let crop = if crop_scrollbar { self.scrollbar.min(self.width - 1) } else { 0 };
        let w = self.width - crop;
        let h = self.height();
        let mut out = Frame::new(w, h);
        for y in 0..h {
            if let Some(row) = self.row(y) {
                let dst = out.row_mut(y);
                let n = row.len().min(w as usize);
                dst[..n].copy_from_slice(&row[..n]);
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Session worker (port of longshot/session.cpp worker side)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode { Auto, Manual }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Speed { Slow, Normal, Fast }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase { Starting, Running, Paused, Problem, Finishing }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Problem { None, NoOverlap, LowMatch, NoScroll, Limit, Bottom, Error }

#[derive(Clone, Debug)]
pub struct LsSnapshot {
    pub phase: Phase,
    pub mode: Mode,
    pub speed: Speed,
    pub problem: Problem,
    pub width: i32,
    pub height: i32,
    pub frame_height: i32,
    pub segments: i32,
    pub can_undo: bool,
    pub pending: bool,
    pub message: String,
    /// Downscaled tail of the composed image (0xAARRGGBB) for the live preview panel.
    pub preview: Option<Arc<gpui::RenderImage>>,
    pub preview_width: f32,
    pub preview_height: f32,
    /// Rows (in the full stitched image) where each new segment starts.
    pub seams: Vec<i32>,
    /// Top row of the currently visible screen inside the stitched image.
    pub view_top: i32,
    /// Bottom row of the currently visible screen (== stitched height).
    pub view_bottom: i32,
}

impl Default for LsSnapshot {
    fn default() -> Self {
        Self {
            phase: Phase::Starting, mode: Mode::Manual, speed: Speed::Normal, problem: Problem::None,
            width: 0, height: 0, frame_height: 0, segments: 0, can_undo: false, pending: false,
            message: String::new(),
            preview: None, preview_width: 0.0, preview_height: 0.0,
            seams: Vec::new(), view_top: 0, view_bottom: 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LsCmd { Pause, Resume, SetMode(Mode), SetSpeed(Speed), Undo, Force, Skip, Finish, Cancel, UserScroll(i32) }

pub enum UiEvent {
    Updated,
    Done { width: i32, height: i32, bgra: Vec<u8> },
}

pub struct SessionHandle {
    pub cmd: async_channel::Sender<LsCmd>,
    pub state: Arc<Mutex<LsSnapshot>>,
}

// Low-level mouse hook: mirrors LumaShot Session::MouseHook. A real wheel or
// click inside the captured region means the user took over scrolling; the
// worker must stop auto-scrolling and switch to manual mode.
static USER_INPUT: AtomicU64 = AtomicU64::new(0);
static SELF_SCROLLING: AtomicU64 = AtomicU64::new(0);
static HOOK_REGION: Mutex<(i32, i32, i32, i32)> = Mutex::new((0, 0, 0, 0));
static HOOK_TX: Mutex<Option<async_channel::Sender<LsCmd>>> = Mutex::new(None);
static HOOK_HANDLE: Mutex<isize> = Mutex::new(0);

unsafe extern "system" fn mouse_hook(code: i32, wparam: windows::Win32::Foundation::WPARAM, lparam: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, HC_ACTION, MSLLHOOKSTRUCT, WM_LBUTTONUP, WM_MOUSEWHEEL};
    if code == HC_ACTION as i32 && (wparam.0 == WM_MOUSEWHEEL as usize || wparam.0 == WM_LBUTTONUP as usize) {
        let info = &*(LPARAM(lparam.0).0 as *const MSLLHOOKSTRUCT);
        // Ignore wheels we injected ourselves (SendInput fallback).
        if now_ms().saturating_sub(SELF_SCROLLING.load(Ordering::SeqCst)) > 400 {
            let (l, t, r, b) = *HOOK_REGION.lock().unwrap();
            if info.pt.x >= l && info.pt.x < r && info.pt.y >= t && info.pt.y < b {
                USER_INPUT.store(now_ms(), Ordering::SeqCst);
                if wparam.0 == WM_MOUSEWHEEL as usize {
                    // wheel delta is the high word of mouseData.
                    let delta = ((info.mouseData >> 16) & 0xFFFF) as i16 as i32;
                    if let Some(tx) = HOOK_TX.lock().unwrap().as_ref() {
                        let _ = tx.try_send(LsCmd::UserScroll(delta));
                    }
                    // Swallow the wheel inside the region so it is delivered
                    // exactly once, to the scroll target under the pointer.
                    return windows::Win32::Foundation::LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

fn install_mouse_hook(region: (i32, i32, i32, i32), tx: async_channel::Sender<LsCmd>) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowsHookExW, WH_MOUSE_LL};
    *HOOK_REGION.lock().unwrap() = region;
    *HOOK_TX.lock().unwrap() = Some(tx);
    unsafe {
        if let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0) {
            *HOOK_HANDLE.lock().unwrap() = hook.0 as isize;
        }
    }
}

fn uninstall_mouse_hook() {
    use windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx;
    let h = std::mem::replace(&mut *HOOK_HANDLE.lock().unwrap(), 0);
    if h != 0 {
        unsafe { let _ = UnhookWindowsHookEx(windows::Win32::UI::WindowsAndMessaging::HHOOK(h as *mut core::ffi::c_void)); }
    }
    *HOOK_TX.lock().unwrap() = None;
}

fn now_ms() -> u64 {
    use windows::Win32::System::SystemInformation::GetTickCount64;
    unsafe { GetTickCount64() }
}

struct Worker {
    region: (i32, i32, i32, i32),
    stitcher: Stitcher,
    options: StitchOptions,
    mode: Mode,
    speed: Speed,
    paused: bool,
    finish: bool,
    cancel: bool,
    retry: bool,
    moving: bool,
    appended_once: bool,
    send_input: bool,
    problem: Problem,
    message: String,
    notches: i32,
    unchanged_steps: i32,
    still_steps: i32,
    pixels_per_notch: f64,
    step_notches: VecDeque<i32>,
    pending_notches: i32,
    /// Last wheel direction seen and direction of the last appended segment.
    /// A reverse wheel is ignored instead of being fed to the forward stitcher.
    last_user_direction: i32,
    stitch_direction: i32,
    last_sample: RowSignatures,
    cmd_rx: async_channel::Receiver<LsCmd>,
    state: Arc<Mutex<LsSnapshot>>,
    events: async_channel::Sender<UiEvent>,
}

fn speed_fraction(speed: Speed) -> f64 {
    match speed { Speed::Slow => 0.35, Speed::Fast => 0.75, Speed::Normal => 0.55 }
}

fn capture_region(region: (i32, i32, i32, i32)) -> Option<Frame> {
    let cap = capture_virtual_desktop(false)?;
    let w = region.2 - region.0;
    let h = region.3 - region.1;
    if w <= 0 || h <= 0 { return None; }
    let x0 = region.0 - cap.origin_x;
    let y0 = region.1 - cap.origin_y;
    if x0 < 0 || y0 < 0 || x0 + w > cap.width as i32 || y0 + h > cap.height as i32 { return None; }
    let mut frame = Frame::new(w, h);
    let stride = cap.width as usize * 4;
    for row in 0..h as usize {
        let src = &cap.bgra[(y0 as usize + row) * stride + x0 as usize * 4..];
        for col in 0..w as usize {
            let b = src[col * 4];
            let g = src[col * 4 + 1];
            let r = src[col * 4 + 2];
            frame.pixels[row * w as usize + col] = 0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
        }
    }
    Some(frame)
}

fn scroll_target(region: (i32, i32, i32, i32)) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        ChildWindowFromPointEx, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT,
        GWL_EXSTYLE, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
        WindowFromPoint, WS_EX_TRANSPARENT,
    };
    unsafe {
        let center = POINT { x: (region.0 + region.2) / 2, y: (region.1 + region.3) / 2 };
        let self_pid = GetCurrentProcessId();
        let mut window = WindowFromPoint(center);
        let mut process = 0u32;
        if !window.0.is_null() {
            GetWindowThreadProcessId(window, Some(&mut process));
        }
        if window.0.is_null() || process == self_pid {
            // Our own bar/viewer is on top: walk the z-order below it.
            window = windows::Win32::Foundation::HWND::default();
            let mut top = windows::Win32::UI::WindowsAndMessaging::GetTopWindow(None).unwrap_or_default();
            while !top.0.is_null() {
                if IsWindowVisible(top).as_bool() {
                    GetWindowThreadProcessId(top, Some(&mut process));
                    if process != self_pid
                        && (GetWindowLongPtrW(top, GWL_EXSTYLE) & WS_EX_TRANSPARENT.0 as isize) == 0 {
                        let mut cloaked = 0u32;
                        let _ = DwmGetWindowAttribute(top, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
                        let mut r = RECT::default();
                        if cloaked == 0 && GetWindowRect(top, &mut r).is_ok()
                            && center.x >= r.left && center.x < r.right
                            && center.y >= r.top && center.y < r.bottom {
                            window = top;
                            break;
                        }
                    }
                }
                top = windows::Win32::UI::WindowsAndMessaging::GetWindow(top, windows::Win32::UI::WindowsAndMessaging::GW_HWNDNEXT).unwrap_or_default();
            }
        }
        // Descend into the deepest child under the center point.
        for _ in 0..32 {
            let mut client = center;
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(window, &mut client);
            let child = ChildWindowFromPointEx(window, client, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT);
            if child.0.is_null() || child == window { break; }
            window = child;
        }
        if window.0.is_null() { None } else { Some(window) }
    }
}

impl Worker {
    fn publish(&mut self) {
        let st = &self.stitcher;
        let finishing = self.finish;
        let phase = if finishing { Phase::Finishing }
            else if !st.started() { Phase::Starting }
            else if self.problem != Problem::None && self.problem != Problem::Bottom && !self.running() { Phase::Problem }
            else if self.paused { Phase::Paused }
            else { Phase::Running };
        let mut snap = LsSnapshot {
            phase,
            mode: self.mode,
            speed: self.speed,
            problem: self.problem,
            width: st.width,
            height: st.height(),
            frame_height: st.frame_height,
            segments: st.segments(),
            can_undo: st.can_undo(),
            pending: st.has_pending(),
            message: self.message.clone(),
            preview: None, preview_width: 0.0, preview_height: 0.0,
            seams: st.seams.clone(),
            view_top: (st.height() - st.frame_height).max(0),
            view_bottom: st.height(),
        };
        // Build a downscaled preview of the bottom of the stitched image, like
        // LumaShot Session::SyncThumb + PaintPanel: keep the newest rows visible.
        if st.started() && st.height() > 0 {
            // LumaShot SyncThumb: downscale the whole stitched image by keeping
            // the aspect ratio, then show the BOTTOM `tail_h` rows (the newest
            // content). `oy` is a row in the downscaled image; the source row is
            // oy / scale. Using thumbnail coordinates directly as source rows
            // (the old bug) only ever showed the TOP of the image.
            let src_w = st.width.max(1);
            let panel_w = 272.0_f64; // preview box inner width in physical px
            let scale = (panel_w / src_w as f64).min(1.0);
            let thumb_w = (src_w as f64 * scale).round().max(1.0) as u32;
            let full_h = (st.height() as f64 * scale).round().max(1.0) as u32;
            let tail_h = full_h.min(400);
            let first_oy = full_h - tail_h;
            let mut rgba = vec![0u8; (thumb_w * tail_h * 4) as usize];
            for oy in first_oy..full_h {
                let ty = (oy - first_oy) as usize;
                let sy0 = (oy as f64 / scale).round() as i32;
                let sy1 = ((oy as f64 + 1.0) / scale).round().max(sy0 as f64 + 1.0) as i32;
                // Average the source rows that collapse into this thumbnail row.
                let mut acc = vec![0u64; thumb_w as usize * 3];
                let mut count = 0u64;
                for sy in sy0..sy1.min(st.height()) {
                    // Zero-copy: read the stitched content row directly instead
                    // of st.row() which clones a Vec for every row.
                    let row: &[u32] = if sy < st.content_rows {
                        st.content_row(sy)
                    } else {
                        continue; // footer rows handled by the stub below
                    };
                    for tx in 0..thumb_w as usize {
                        let sx = ((tx as f64 / thumb_w as f64) * src_w as f64).min((src_w - 1) as f64) as usize;
                        let pix = row[sx.min(row.len()-1)];
                        let o = tx * 3;
                        acc[o] += (pix & 0xFF) as u64;
                        acc[o+1] += ((pix >> 8) & 0xFF) as u64;
                        acc[o+2] += ((pix >> 16) & 0xFF) as u64;
                    }
                    count += 1;
                }
                let n = count.max(1);
                for tx in 0..thumb_w as usize {
                    let o = (ty * thumb_w as usize + tx) * 4;
                    let a = tx * 3;
                    rgba[o] = (acc[a] / n) as u8;
                    rgba[o+1] = (acc[a+1] / n) as u8;
                    rgba[o+2] = (acc[a+2] / n) as u8;
                    rgba[o+3] = 255;
                }
            }
            if let Some(img) = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(thumb_w, tail_h, rgba.clone()) {
                snap.preview = Some(Arc::new(gpui::RenderImage::new(SmallVec::from_elem(ImageFrame::new(img), 1))));
                snap.preview_width = thumb_w as f32;
                snap.preview_height = tail_h as f32;
            }
        }
        if let Ok(mut guard) = self.state.lock() { *guard = snap; }
        let _ = self.events.try_send(UiEvent::Updated);
    }

    fn running(&self) -> bool {
        if self.paused { return false; }
        if self.problem == Problem::None || self.problem == Problem::Bottom { return true; }
        self.mode == Mode::Manual && (self.problem == Problem::NoOverlap || self.problem == Problem::NoScroll)
    }

    fn drain(&mut self) -> bool {
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                LsCmd::Cancel => { self.cancel = true; return false; }
                LsCmd::Finish => { self.finish = true; }
                LsCmd::Pause => { self.paused = true; }
                LsCmd::Resume => {
                    self.paused = false;
                    if self.problem != Problem::Error && self.problem != Problem::None {
                        self.stitcher.pending = None;
                        self.problem = Problem::None;
                        self.message.clear();
                    }
                    self.unchanged_steps = 0;
                    self.still_steps = 0;
                }
                LsCmd::SetMode(mode) => {
                    self.mode = mode;
                    self.paused = false;
                    if self.problem != Problem::Error { self.problem = Problem::None; }
                    self.stitcher.pending = None;
                    self.unchanged_steps = 0;
                    self.still_steps = 0;
                    self.message = if mode == Mode::Manual { "手动模式：在选区里滚动页面，停下后自动拼接".into() } else { String::new() };
                    self.last_sample = RowSignatures { hash: vec![], uniform: vec![], profile: vec![] };
                }
                LsCmd::SetSpeed(speed) => { self.speed = speed; }
                LsCmd::Undo => {
                    if self.stitcher.undo() {
                        self.problem = Problem::None;
                        let notches = self.step_notches.pop_back().unwrap_or(0);
                        if self.mode == Mode::Auto && notches > 0 {
                            self.scroll(notches, -1);
                            self.paused = true;
                            self.message = "已撤回一段，按空格继续".into();
                        } else {
                            self.message = "已撤回一段".into();
                        }
                        self.last_sample = RowSignatures { hash: vec![], uniform: vec![], profile: vec![] };
                    }
                }
                LsCmd::Force => {
                    if self.stitcher.has_pending() {
                        let fresh = capture_region(self.region);
                        let hint = self.stitcher.pending_shift();
                        let result = self.stitcher.accept_pending(fresh.as_ref(), hint);
                        if result.status == StitchStatus::Appended || result.status == StitchStatus::Limit {
                            self.record_segment(self.pending_notches);
                        }
                        self.pending_notches = 0;
                        self.problem = Problem::None;
                        self.message.clear();
                        self.paused = false;
                        if result.status == StitchStatus::Limit {
                            self.problem = Problem::Limit;
                            self.message = "已达到 30,000 px 高度上限".into();
                            self.finish = true;
                        }
                    }
                }
                LsCmd::Skip => {
                    self.stitcher.pending = None;
                    self.problem = Problem::None;
                    self.message.clear();
                    self.paused = false;
                    self.retry = true;
                }
                LsCmd::UserScroll(delta) => {
                    // Real wheel inside the region: the user takes over
                    // (LumaShot Session::Message kUserInput). We deliver the
                    // wheel ourselves to the window under the selection centre
                    // so it works even when the bar holds keyboard focus.
                    USER_INPUT.store(now_ms(), Ordering::SeqCst);
                    if self.mode == Mode::Auto {
                        self.mode = Mode::Manual;
                        self.message = "手动模式：在选区里滚动页面，停下后自动拼接".into();
                        self.last_sample = RowSignatures { hash: vec![], uniform: vec![], profile: vec![] };
                    }
                    self.problem = Problem::None;
                    self.stitcher.pending = None;
                    self.moving = true;
                    // Deliver immediately so scrolling feels responsive (no
                    // per-notch 110ms queue delay). The hook already swallowed
                    // the system wheel, so this is the only delivery.
                    let notches = (delta / 120).abs().max(1).min(3);
                    let direction = if delta < 0 { 1 } else { -1 };
                    self.last_user_direction = direction;
                    self.scroll(notches, direction);
                    self.last_sample = RowSignatures { hash: vec![], uniform: vec![], profile: vec![] };
                }
            }
        }
        true
    }

    fn wait_ms(&mut self, ms: u64) -> bool {
        let start = Instant::now();
        loop {
            if !self.drain() { return false; }
            if self.finish { return false; }
            if start.elapsed() >= Duration::from_millis(ms) { return true; }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn settle(&mut self, first_delay: u64, limit_ms: u64) -> Option<Frame> {
        let start = Instant::now();
        if !self.wait_ms(first_delay) { return None; }
        let mut previous = capture_region(self.region)?;
        let mut previous_rows = sign_rows(&previous, self.stitcher.guard);
        loop {
            if !self.wait_ms(55) { return None; }
            let mut current = capture_region(self.region)?;
            let rows = sign_rows(&current, self.stitcher.guard);
            if same_position_ratio(&previous_rows, &rows) >= 0.98
                || start.elapsed() > Duration::from_millis(limit_ms) {
                return Some(std::mem::replace(&mut current, Frame::new(0, 0)));
            }
            previous = current;
            previous_rows = rows;
        }
    }

    fn scroll(&mut self, notches: i32, direction: i32) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{MOUSEEVENTF_WHEEL, mouse_event};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_MOUSEWHEEL};
        let center = ((self.region.0 + self.region.2) / 2, (self.region.1 + self.region.3) / 2);
        let delta = (-120 * direction) as i32;
        if !self.send_input {
            if let Some(target) = scroll_target(self.region) {
                for i in 0..notches {
                    let wparam = ((delta as i16 as u16) as usize) << 16;
                    let lparam = (((center.1 as i16 as u16) as usize) << 16) | ((center.0 as i16 as u16) as usize);
                    unsafe {
                        let _ = PostMessageW(Some(target), WM_MOUSEWHEEL, windows::Win32::Foundation::WPARAM(wparam), windows::Win32::Foundation::LPARAM(lparam as isize));
                    }
                    if i + 1 < notches && !self.wait_ms(12) { return; }
                }
                return;
            }
            self.send_input = true;
        }
        SELF_SCROLLING.store(now_ms(), Ordering::SeqCst);
        unsafe {
            let mut saved = windows::Win32::Foundation::POINT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut saved);
            let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(center.0, center.1);
            for _ in 0..notches {
                mouse_event(MOUSEEVENTF_WHEEL, 0, 0, delta, 0);
                std::thread::sleep(Duration::from_millis(18));
            }
            std::thread::sleep(Duration::from_millis(30));
            let _ = windows::Win32::UI::WindowsAndMessaging::SetCursorPos(saved.x, saved.y);
        }
    }

    fn record_segment(&mut self, notches: i32) {
        self.step_notches.push_back(notches);
        while self.step_notches.len() > self.options.history.max(1) {
            self.step_notches.pop_front();
        }
    }

    fn auto_step(&mut self) {
        let notches = self.notches;
        let hint = if self.pixels_per_notch > 0.0 {
            (self.pixels_per_notch * notches as f64).round() as i32
        } else { 0 };
        if self.retry { self.retry = false; } else { self.scroll(notches, 1); }
        let Some(frame) = self.settle(90, 1200) else { return; };
        // The user may have scrolled inside the region while we were waiting;
        // the mouse hook switches us to Manual. Let manual mode stitch that
        // frame instead of double-scrolling / mis-reporting a low match.
        if self.mode == Mode::Manual {
            self.last_sample = sign_rows(&frame, self.stitcher.guard);
            self.moving = true;
            self.publish();
            return;
        }
        let mut result = self.stitcher.add(&frame, hint);
        if result.status == StitchStatus::Unchanged {
            if !self.wait_ms(320) { return; }
            if let Some(f2) = capture_region(self.region) {
                result = self.stitcher.add(&f2, hint);
            }
        }
        if result.status == StitchStatus::Unchanged {
            if !self.appended_once {
                self.still_steps += 1;
                if self.still_steps >= 2 {
                    self.still_steps = 0;
                    if !self.send_input {
                        self.send_input = true;
                    } else {
                        self.mode = Mode::Manual;
                        self.problem = Problem::NoScroll;
                        self.message = "这个窗口不响应自动滚动，已切到手动模式：请在选区里滚动滚轮。".into();
                        self.last_sample = RowSignatures { hash: vec![], uniform: vec![], profile: vec![] };
                    }
                }
            } else {
                self.unchanged_steps += 1;
                if self.unchanged_steps >= 2 {
                    self.problem = Problem::Bottom;
                    self.message = "已到达页面底部".into();
                    self.finish = true;
                }
            }
            self.publish();
            return;
        }
        let mut attempts = 0;
        while result.status == StitchStatus::LowMatch && attempts < 2 {
            let Some(again) = self.settle(if attempts == 0 { 250 } else { 500 }, 1200) else { return; };
            result = self.stitcher.add(&again, hint);
            attempts += 1;
        }
        if result.status == StitchStatus::Unchanged { self.publish(); return; }
        self.unchanged_steps = 0;
        self.still_steps = 0;
        self.handle(result, true, notches);
    }

    fn manual_step(&mut self) {
        // The mouse hook delivers real wheels immediately in drain(). Here we
        // only need to sample once the screen settles and stitch.
        // LumaShot: recent user wheel/click shortens the wait so stitching
        // happens promptly after the user scrolls in the selected region.
        let since_input = now_ms().saturating_sub(USER_INPUT.load(Ordering::SeqCst));
        let recent = self.moving || since_input < 1500;
        if !self.wait_ms(if recent { 60 } else { 300 }) { return; }
        let Some(current) = capture_region(self.region) else { return; };
        let rows = sign_rows(&current, self.stitcher.guard);
        // Fresh scroll resets last_sample. Establish baseline from THIS frame
        // and take one more short sample in the same tick instead of wasting a
        // whole loop iteration (which added >100ms to every preview update).
        let stable = if self.last_sample.hash.is_empty() {
            self.last_sample = rows.clone();
            if !self.wait_ms(50) { return; }
            let Some(c2) = capture_region(self.region) else { return; };
            let r2 = sign_rows(&c2, self.stitcher.guard);
            let ok = same_position_ratio(&rows, &r2) >= 0.98;
            self.last_sample = r2;
            if !ok { self.moving = true; return; }
            true
        } else {
            let ok = same_position_ratio(&self.last_sample, &rows) >= 0.98;
            self.last_sample = rows;
            ok
        };
        if !stable { self.moving = true; return; }
        if !self.moving { return; }
        self.moving = false;
        if self.stitch_direction != 0 && self.last_user_direction != 0
            && self.last_user_direction != self.stitch_direction {
            // The stitcher composes forward-only. Do not turn a brief reverse
            // wheel into a red NoOverlap error or corrupt the segment history;
            // keep the last forward frame as the stitch anchor and wait for the
            // user to resume the original direction.
            self.problem = Problem::None;
            self.message = "检测到反向滚动，已忽略这一段，请继续向前滚动".into();
            self.publish();
            return;
        }
        let mut result = self.stitcher.add(&current, 0);
        // Transient overlays / lazy repaints often cause a poor first match;
        // give the screen a moment and look again before bothering the user
        // (same as LumaShot's LowMatch retries).
        if result.status == StitchStatus::LowMatch || result.status == StitchStatus::NoOverlap {
            if !self.wait_ms(120) { return; }
            if let Some(again) = capture_region(self.region) {
                let again_rows = sign_rows(&again, self.stitcher.guard);
                if same_position_ratio(&self.last_sample, &again_rows) >= 0.98 {
                    result = self.stitcher.add(&again, 0);
                } else {
                    self.moving = true;
                }
                self.last_sample = again_rows;
                if self.moving { return; }
            }
        }
        if result.status == StitchStatus::Unchanged { return; }
        self.handle(result, false, 0);
    }

    fn handle(&mut self, result: StitchResult, automatic: bool, notches: i32) {
        // While the user is actively wheel-scrolling, a poor overlap is almost
        // always a transient frame (mid-animation / lazy repaint). Stay quiet
        // and let the next settle retry; only show a red notice once scrolling
        // has actually stopped. This avoids the misleading "不匹配" flash.
        let scrolling = now_ms().saturating_sub(USER_INPUT.load(Ordering::SeqCst)) < 700;
        if scrolling && (result.status == StitchStatus::NoOverlap || result.status == StitchStatus::LowMatch) {
            self.problem = Problem::None;
            self.message.clear();
            self.moving = true;
            return;
        }
        match result.status {
            StitchStatus::Appended | StitchStatus::Limit => {
                self.problem = Problem::None;
                self.message.clear();
                self.appended_once = true;
                self.record_segment(if automatic { notches } else { 0 });
                if !automatic && self.last_user_direction != 0 {
                    self.stitch_direction = self.last_user_direction;
                }
                if automatic && notches > 0 {
                    let per = result.shift as f64 / notches as f64;
                    self.pixels_per_notch = if self.pixels_per_notch > 0.0 {
                        0.5 * self.pixels_per_notch + 0.5 * per
                    } else { per };
                    let band = self.stitcher.band_rows().max(1) as f64;
                    let mut n = ((speed_fraction(self.speed) * band / self.pixels_per_notch).round() as i32).clamp(1, 12);
                    while n > 1 && n as f64 * self.pixels_per_notch > 0.8 * band { n -= 1; }
                    self.notches = n;
                }
                if result.status == StitchStatus::Limit {
                    self.problem = Problem::Limit;
                    self.message = "已达到 30,000 px 高度上限".into();
                    self.finish = true;
                }
            }
            StitchStatus::NoOverlap => {
                if automatic && notches > 1 {
                    self.scroll(notches, -1);
                    self.notches = (notches / 2).max(1);
                    self.pixels_per_notch = 0.0;
                    self.settle(90, 1200);
                } else {
                    self.problem = Problem::NoOverlap;
                    self.message = if automatic {
                        "这一步跨度较大，继续滚动或点“完成”即可。".into()
                    } else {
                        "跨度较大，继续滚动或点“完成”即可。".into()
                    };
                }
            }
            StitchStatus::LowMatch => {
                self.pending_notches = if automatic { notches } else { 0 };
                self.problem = Problem::LowMatch;
                self.message = format!(
                    "这一段和上一段的重叠部分差异较大（相似度 {}%），可能有动画或内容还在加载。",
                    (result.match_ratio * 100.0).round() as i32
                );
            }
            StitchStatus::Mismatch => {
                self.problem = Problem::Error;
                self.message = "选区尺寸发生变化，无法继续拼接。".into();
            }
            _ => {}
        }
        self.publish();
    }

    fn finish_work(&mut self) {
        if let Some(frame) = capture_region(self.region) {
            let result = self.stitcher.add(&frame, 0);
            if result.status == StitchStatus::LowMatch { self.stitcher.pending = None; }
        }
        self.publish();
        if self.cancel { return; }
        let image = self.stitcher.compose(false);
        crate::platform::log::write(&format!("longshot: done composed {}x{}", image.width, image.height));
        let _ = self.events.try_send(UiEvent::Done {
            width: image.width,
            height: image.height,
            bgra: image.to_bgra_bytes(),
        });
    }

    fn run(mut self) {
        // The overlay is kept visible (LumaShot frame window) but marked
        // WDA_EXCLUDEFROMCAPTURE, so it never appears in captures. Just wait a
        // moment for DWM to apply and the screen to settle.
        if !self.wait_ms(180) { return; }
        // Like LumaShot's wait for DWM, but verify the screen is actually stable
        // (our GPUI overlay window may take a few frames to disappear and during
        // teardown may briefly paint dark).
        let mut first = None;
        for _ in 0..30 {
            let Some(a) = capture_region(self.region) else { break; };
            if !self.wait_ms(60) { return; }
            let Some(b) = capture_region(self.region) else { break; };
            let sa = sign_rows(&a, effective_guard(a.width, self.options.guard));
            let sb = sign_rows(&b, effective_guard(b.width, self.options.guard));
            if same_position_ratio(&sa, &sb) >= 0.98 {
                first = Some(b);
                break;
            }
        }
        let Some(first) = first else {
            self.problem = Problem::Error;
            self.message = "截取屏幕失败。".into();
            self.publish();
            return;
        };
        self.stitcher.add(&first, 0);
        self.last_sample = sign_rows(&first, self.stitcher.guard);
        self.message.clear();
        self.publish();
        loop {
            if !self.drain() { return; }
            if self.finish {
                self.finish_work();
                return;
            }
            if self.running() {
                if self.mode == Mode::Auto { self.auto_step(); } else { self.manual_step(); }
                continue;
            }
            if !self.wait_ms(60) {
                if self.finish { self.finish_work(); }
                return;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Bar window UI
// ---------------------------------------------------------------------------

const BAR_H: f32 = 52.0;
const BAR_W: f32 = 780.0;

struct LongBarView {
    focus: FocusHandle,
    state: Arc<Mutex<LsSnapshot>>,
    cmd: async_channel::Sender<LsCmd>,
    events: async_channel::Receiver<UiEvent>,
    snapshot: LsSnapshot,
    handle: Option<AnyWindowHandle>,
    finished: bool,
    cancel_clicked: bool,
    region: (i32, i32, i32, i32),
}

impl LongBarView {
    fn send(&self, cmd: LsCmd) {
        let _ = self.cmd.try_send(cmd);
    }

    fn button(&self, label: &str, active: bool, primary: bool, cmd: LsCmd, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let fg = if active || primary { 0xFFFFFFFF } else { 0x1F1F1F };
        let bg = if active || primary { 0x0078D4 } else { 0xFFFFFF };
        div()
            .id(gpui::SharedString::from(format!("ls-bar-{:?}", cmd)))
            .h(px(28.))
            .px(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(rgba(if active || primary { 0x00000000 } else { 0xDDDDDDFF }))
            .bg(rgba((bg << 8) | 0xFF))
            .text_size(px(12.))
            .text_color(rgba((fg << 8) | 0xFF))
            .cursor_pointer()
            .hover(|style| style.bg(rgba(if active || primary { 0x0A6CCBFF } else { 0xEDEDEDFF })))
            .child(label.to_string())
            .on_click(cx.listener(move |this, _ev: &gpui::ClickEvent, window, cx| {
                let is_cancel = cmd == LsCmd::Cancel;
                this.send(cmd);
                if is_cancel {
                    // Close the bar immediately: don't wait for the worker to
                    // unwind from a capture/scroll. The worker still receives
                    // Cancel and the relay closes panel/overlay when its event
                    // channel ends.
                    this.cancel_clicked = true;
                    window.remove_window();
                }
                cx.notify();
            }))
    }
}

impl Focusable for LongBarView {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

impl Render for LongBarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.snapshot = self.state.lock().map(|s| s.clone()).unwrap_or_default();
        let s = self.snapshot.clone();
        let status = match s.phase {
            Phase::Starting => "正在准备…".to_string(),
            Phase::Finishing => "正在生成长图…".to_string(),
            _ => {
                let mode = match s.mode { Mode::Auto => "自动", Mode::Manual => "手动" };
                let speed = match s.speed { Speed::Slow => "慢", Speed::Normal => "中", Speed::Fast => "快" };
                format!("{} · {} · {} 段 · {}×{}", mode, speed, s.segments.max(1), s.width.max(0), s.height.max(0))
            }
        };
        let status_color: u32 = match s.phase {
            Phase::Problem => 0xDC2626FF,
            Phase::Paused => 0xB45309FF,
            _ => 0x1F2937FF,
        };
        let message = if s.message.is_empty() { status } else { format!("{} — {}", status, s.message) };
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .h(px(BAR_H))
            .w_full()
            .bg(rgba(0xF7F7F7FF))
            .border_1()
            .border_color(rgba(0xD0D0D0FF))
            .rounded(px(8.))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgba(status_color))
                    .child(message),
            );
        let paused = s.phase == Phase::Paused;
        row = row
            .child(self.button("自动", s.mode == Mode::Auto, false, LsCmd::SetMode(Mode::Auto), cx))
            .child(self.button("手动", s.mode == Mode::Manual, false, LsCmd::SetMode(Mode::Manual), cx))
            .child(self.button(match s.speed { Speed::Slow => "慢", Speed::Normal => "中", Speed::Fast => "快" },
                false, false, LsCmd::SetSpeed(match s.speed { Speed::Slow => Speed::Normal, Speed::Normal => Speed::Fast, Speed::Fast => Speed::Slow }), cx))
            .child(self.button(if paused { "继续" } else { "暂停" }, false, false,
                if paused { LsCmd::Resume } else { LsCmd::Pause }, cx))
            .child(self.button("撤销", false, false, LsCmd::Undo, cx));
        if s.problem == Problem::LowMatch {
            row = row
                .child(self.button("强制拼接", false, false, LsCmd::Force, cx))
                .child(self.button("跳过", false, false, LsCmd::Skip, cx));
        } else if s.problem == Problem::NoOverlap && s.mode == Mode::Auto {
            row = row.child(self.button("重试", false, false, LsCmd::Resume, cx));
        }
        row = row
            .child(self.button("取消", false, false, LsCmd::Cancel, cx))
            .child(self.button("完成", false, true, LsCmd::Finish, cx));
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _window, cx| {
                let key = event.keystroke.key.as_str();
                let snap = this.state.lock().map(|s| s.clone()).unwrap_or_default();
                match key {
                    "space" => {
                        if snap.phase == Phase::Paused { this.send(LsCmd::Resume); } else { this.send(LsCmd::Pause); }
                    }
                    "a" => {
                        this.send(LsCmd::SetMode(if snap.mode == Mode::Auto { Mode::Manual } else { Mode::Auto }));
                    }
                    "s" => {
                        let next = match snap.speed { Speed::Slow => Speed::Normal, Speed::Normal => Speed::Fast, Speed::Fast => Speed::Slow };
                        this.send(LsCmd::SetSpeed(next));
                    }
                    "backspace" => this.send(LsCmd::Undo),
                    "enter" => { if snap.segments > 0 { this.send(LsCmd::Finish); } }
                    "escape" => this.send(LsCmd::Cancel),
                    _ => {}
                }
                cx.notify();
            }))
            .child(row)
    }
}

// ---------------------------------------------------------------------------
// Live preview panel (mirror of LumaShot Session's panel_ / PaintPanel).
// ---------------------------------------------------------------------------

const PANEL_W: f32 = 300.0;
const PANEL_H: f32 = 430.0;

struct LongPanelView {
    focus: FocusHandle,
    state: Arc<Mutex<LsSnapshot>>,
    cmd: async_channel::Sender<LsCmd>,
    snapshot: LsSnapshot,
    handle: Option<AnyWindowHandle>,
}

impl LongPanelView {
    fn send(&self, cmd: LsCmd) { let _ = self.cmd.try_send(cmd); }
}

impl Focusable for LongPanelView {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

impl Render for LongPanelView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.snapshot = self.state.lock().map(|s| s.clone()).unwrap_or_default();
        let s = self.snapshot.clone();
        let mut col = div()
            .flex()
            .flex_col()
            .size_full()
            .track_focus(&self.focus)
            .bg(rgba(0xF7F7F7FF))
            .border_1()
            .border_color(rgba(0xD0D0D0FF))
            .rounded(px(8.))
            .px(px(12.))
            .py(px(10.))
            .gap(px(8.));
        col = col.child(
            div().flex().items_center().justify_between().child(
                div().text_size(px(13.)).text_color(rgba(0x1F2937FF)).child("实时拼接预览")
            ).child(
                div().flex().items_center().gap(px(6.))
                    .child(
                        div().px(px(8.)).py(px(2.)).rounded(px(10.)).bg(rgba(0x2A3B82F6))
                            .text_size(px(11.)).text_color(rgba(0x0078D4FF))
                            .child(format!("{} 段", s.segments.max(0)))
                    )
                    .child(
                        // Always-available exit, independent of the bar (which
                        // can be covered by this topmost panel).
                        div().id("ls-panel-cancel").px(px(8.)).py(px(2.)).rounded(px(5.))
                            .bg(rgba(0xFEE2E2FF)).text_color(rgba(0xDC2626FF)).text_size(px(11.))
                            .cursor_pointer().child("取消")
                            .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, _| {
                                this.send(LsCmd::Cancel);
                                window.remove_window();
                            }))
                    )
            )
        );
        // Preview box with the downscaled tail image.
        let mut box_el = div()
            .w_full().flex_1().min_h(px(120.))
            .rounded(px(10.)).bg(rgba(0xFFFFFFFF))
            .border_1().border_color(rgba(0xE0E0E0FF))
            .overflow_hidden()
            .flex().items_end().justify_center();
        if let Some(img) = s.preview.clone() {
            let seams = s.seams.clone();
            let view_top = s.view_top;
            let view_bottom = s.view_bottom;
            let img_w = s.preview_width.max(1.0);
            let img_h = s.preview_height.max(1.0);
            let src_w = s.width.max(1) as f32;
            let scale = (img_w / src_w).min(1.0);
            // The preview shows the bottom `img_h` thumbnail rows of the full
            // image: source row = (first_oy + ty) / scale. Compute first_oy.
            let full_h = (s.height.max(0) as f32 * scale).round().max(1.0);
            let first_oy = (full_h - img_h).max(0.0);
            box_el = box_el.child(
                canvas(
                    move |_bounds, _window, _cx| (img.clone(), seams.clone(), view_top, view_bottom, img_w, img_h, scale, first_oy),
                    |bounds, (img, seams, view_top, view_bottom, img_w, img_h, scale, first_oy), window, _cx| {
                        let sz = img.size(0);
                        let sw = sz.width.0 as f32;
                        let sh = sz.height.0 as f32;
                        if sw <= 0.0 || sh <= 0.0 { return; }
                        let k = (bounds.size.width / px(1.0) / sw).min((bounds.size.height / px(1.0) / sh).max(0.0));
                        let dw = sw * k; let dh = sh * k;
                        let ox = ((bounds.size.width / px(1.0) - dw).max(0.0)) / 2.0;
                        let oy = ((bounds.size.height / px(1.0) - dh).max(0.0)) / 2.0;
                        let origin = point(bounds.origin.x + px(ox), bounds.origin.y + px(oy));
                        let dst = Bounds { origin, size: size(px(dw), px(dh)) };
                        let _ = window.paint_image(dst, gpui::Corners::default(), img.clone(), 0, false);
                        // Current viewport inside the stitched result (LumaShot PaintPanel vy0/vy1).
                        let map_y = |src_row: f32| -> f32 {
                            let oy_row = src_row * scale;
                            origin.y / px(1.0) + (oy_row - first_oy) * k
                        };
                        let top = map_y(view_top as f32);
                        let bottom = map_y(view_bottom as f32);
                        let top = top.max(origin.y / px(1.0));
                        let bottom = bottom.min(origin.y / px(1.0) + dh);
                        if bottom > top {
                            window.paint_quad(gpui::fill(
                                Bounds { origin: point(origin.x, px(top)), size: size(px(dw), px(bottom - top)) },
                                rgba(0x3B82F622),
                            ));
                        }
                        // Seam markers (dashed rows where each segment starts).
                        for &row in seams.iter() {
                            let y = map_y(row as f32);
                            if y < origin.y / px(1.0) || y > origin.y / px(1.0) + dh { continue; }
                            let mut x = origin.x / px(1.0);
                            while x < origin.x / px(1.0) + dw {
                                window.paint_quad(gpui::fill(
                                    Bounds { origin: point(px(x), px(y)), size: size(px(4.0), px(1.0)) },
                                    rgba(0x3B82F6AA),
                                ));
                                x += 8.0;
                            }
                        }
                        let _ = (img_w, img_h);
                    },
                ).size_full(),
            );
        } else {
            box_el = box_el.child(
                div().text_size(px(12.)).text_color(rgba(0x6B7280FF)).child("正在截取第一屏…")
            );
        }
        col = col.child(box_el);
        // Problem notice card with actions (LumaShot PaintPanel notice card).
        let problem = s.problem;
        if problem != Problem::None && problem != Problem::Bottom && s.phase != Phase::Starting {
            let tone = if problem == Problem::Error || problem == Problem::NoOverlap || problem == Problem::LowMatch {
                0xDC2626FF
            } else { 0x3B82F6FF };
            col = col.child(
                div().rounded(px(8.)).border_1().border_color(rgba(tone))
                    .bg(rgba(0xFEF2F2FF)).px(px(10.)).py(px(8.))
                    .child(div().text_size(px(11.5)).text_color(rgba(tone)).child(s.message.clone()))
                    .child(
                        div().mt(px(6.)).flex().gap(px(6.))
                            .child({
                                let cmd = if problem == Problem::LowMatch { LsCmd::Force }
                                          else if problem == Problem::NoOverlap && s.mode == Mode::Auto { LsCmd::Resume }
                                          else { LsCmd::Undo };
                                div().id("ls-panel-action1").px(px(10.)).py(px(3.)).rounded(px(5.))
                                    .bg(rgba(0x0078D4FF)).text_color(rgba(0xFFFFFFFF)).text_size(px(11.))
                                    .cursor_pointer().child(
                                        if problem == Problem::LowMatch { "仍然拼接" }
                                        else if problem == Problem::NoOverlap && s.mode == Mode::Auto { "继续" }
                                        else { "撤回" }
                                    ).on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, _| this.send(cmd)))
                            })
                            .child(
                                div().id("ls-panel-done").px(px(10.)).py(px(3.)).rounded(px(5.))
                                    .bg(rgba(0xE5E7EBFF)).text_color(rgba(0x1F2937FF)).text_size(px(11.))
                                    .cursor_pointer().child("完成")
                                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, _| this.send(LsCmd::Finish)))
                            )
                    )
            );
        } else if !s.message.is_empty() {
            col = col.child(
                div().text_size(px(11.)).text_color(rgba(0x6B7280FF)).child(s.message.clone())
            );
        }
        // Stats (height / segments / estimated PNG), like LumaShot PaintPanel.
        let est_mb = (s.width.max(0) as f64 * s.height.max(0) as f64 * 4.0 / 5.0 / 1024.0 / 1024.0);
        col = col.child(
            div().flex().items_center().justify_between().text_size(px(11.))
                .text_color(rgba(0x4B5563FF))
                .child(format!("高度 {} px", s.height.max(0)))
                .child(format!("{} 段", s.segments.max(0)))
                .child(format!("约 {:.1} MB", est_mb))
        );
        col
    }
}

fn work_area_for(region: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
    use windows::Win32::Foundation::{POINT, RECT};
    unsafe {
        let center = POINT { x: (region.0 + region.2) / 2, y: (region.1 + region.3) / 2 };
        let monitor = MonitorFromRect(
            &RECT { left: center.x, top: center.y, right: center.x + 1, bottom: center.y + 1 },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let r = info.rcWork;
            (r.left, r.top, r.right, r.bottom)
        } else {
            (0, 0, 1920, 1080)
        }
    }
}

/// Start a long-screenshot session for a physical-pixel screen region.
pub fn start(region: (i32, i32, i32, i32), overlay: Option<AnyWindowHandle>, cx: &mut App) {
    let (l, t, r, b) = region;
    if r - l < 32 || b - t < 32 {
        crate::platform::log::write(&format!("longshot: region too small ({},{},{},{})", l, t, r, b));
        return;
    }
    let work = work_area_for(region);
    let gap = 10;
    let bw = BAR_W as i32;
    let bh = BAR_H as i32;
    let x = ((l + r - bw) / 2).clamp(work.0 + 8, (work.2 - 8 - bw).max(work.0 + 8));
    let mut y = b + gap;
    if y + bh > work.3 - 8 {
        y = t - gap - bh;
        if y < work.1 + 8 { y = b - gap - bh; }
    }
    let (state, events_tx, events_rx, cmd_tx, cmd_rx) = {
        let state = Arc::new(Mutex::new(LsSnapshot::default()));
        let (events_tx, events_rx) = async_channel::unbounded::<UiEvent>();
        let (cmd_tx, cmd_rx) = async_channel::unbounded::<LsCmd>();
        (state, events_tx, events_rx, cmd_tx, cmd_rx)
    };
    let worker_state = state.clone();
    let worker_events = events_tx.clone();
    let options = StitchOptions::default();
    std::thread::Builder::new().name("claunch-longshot".into()).spawn(move || {
        let worker = Worker {
            region,
            stitcher: Stitcher::new(options),
            options,
            mode: Mode::Manual,
            speed: Speed::Normal,
            paused: false,
            finish: false,
            cancel: false,
            retry: false,
            moving: false,
            appended_once: false,
            send_input: false,
            problem: Problem::None,
            message: String::new(),
            notches: 1,
            unchanged_steps: 0,
            still_steps: 0,
            pixels_per_notch: 0.0,
            step_notches: VecDeque::new(),
            pending_notches: 0,
            last_user_direction: 0,
            stitch_direction: 0,
            last_sample: RowSignatures { hash: vec![], uniform: vec![], profile: vec![] },
            cmd_rx,
            state: worker_state,
            events: worker_events,
        };
        worker.run();
        uninstall_mouse_hook();
    }).ok();
    install_mouse_hook(region, cmd_tx.clone());

    // Live preview panel (LumaShot panel_): place to the right of the region,
    // or to the left / inside when the monitor has no room.
    let pw = PANEL_W as i32;
    let ph = PANEL_H as i32;
    let mut px_pos = r + 12;
    if px_pos + pw > work.2 - 8 {
        px_pos = l - 12 - pw;
        if px_pos < work.0 + 8 { px_pos = r - pw - 12; }
    }
    let py_pos = t.clamp(work.1 + 8, (work.3 - 8 - ph).max(work.1 + 8));
    let panel_state = state.clone();
    let panel_cmd = cmd_tx.clone();
    let panel_view_holder: Arc<Mutex<Option<gpui::WeakEntity<LongPanelView>>>> = Arc::new(Mutex::new(None));
    let panel_win_holder: Arc<Mutex<Option<AnyWindowHandle>>> = Arc::new(Mutex::new(None));
    let ph_holder = panel_win_holder.clone();
    let pv_holder = panel_view_holder.clone();
    let _ = cx.open_window(WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(px_pos as f32), px(py_pos as f32)), size: size(px(PANEL_W), px(PANEL_H)),
        })),
        titlebar: None, focus: false, show: true, kind: WindowKind::PopUp,
        is_movable: true, is_resizable: false, is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("claunch2-longshot-panel".to_string()),
        ..Default::default()
    }, move |window, cx| {
        let view = cx.new(|cx| LongPanelView {
            focus: cx.focus_handle(), state: panel_state.clone(),
            cmd: panel_cmd.clone(),
            snapshot: LsSnapshot::default(), handle: None,
        });
        *ph_holder.lock().unwrap() = Some(window.window_handle());
        *pv_holder.lock().unwrap() = Some(view.downgrade());
        if let Some(hwnd) = crate::platform::win::hwnd(window) {
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{
                    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
                };
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                if px_pos < region.2 && px_pos + pw > region.0 && py_pos < region.3 && py_pos + ph > region.1 {
                    let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                }
            }
        }
        view
    });

    let bounds = Bounds { origin: point(px(x as f32), px(y as f32)), size: size(px(BAR_W), px(BAR_H)) };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("claunch2-longshot-bar".to_string()),
        ..Default::default()
    };
    let handle_state = state.clone();
    let handle_cmd = cmd_tx.clone();
    let handle_events = events_rx.clone();
    let result = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| LongBarView {
            focus: cx.focus_handle(),
            state: handle_state.clone(),
            cmd: handle_cmd.clone(),
            events: handle_events.clone(),
            snapshot: LsSnapshot::default(),
            handle: None,
            finished: false,
            cancel_clicked: false,
            region,
        });
        let wh = window.window_handle();
        view.update(cx, |v, _| v.handle = Some(wh));
        window.focus(&view.read(cx).focus_handle(cx));
        if let Some(hwnd) = crate::platform::win::hwnd(window) {
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{
                    HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
                };
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                // Only hide the bar from capture when it overlaps the captured
                // region (LumaShot excludes all long-capture chrome from capture;
                // keeping it capturable when outside lets external screenshots
                // and debugging see the bar).
                if x < region.2 && x + bw > region.0 && y < region.3 && y + bh > region.1 {
                    let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
                }
            }
        }
        // Relay worker events to the bar and preview panel views.
        let state2 = handle_state.clone();
        let weak = view.downgrade();
        let panel_view = panel_view_holder.clone();
        let panel_win = panel_win_holder.clone();
        let overlay_close = overlay.clone();
        cx.spawn(async move |cx| {
            let mut done: Option<(i32, i32, Vec<u8>)> = None;
            while let Ok(ev) = handle_events.recv().await {
                match ev {
                    UiEvent::Updated => {
                        // Coalesce: drop any queued-but-not-yet-rendered updates
                        // and paint only the newest snapshot. The state Arc is
                        // the source of truth, so intermediate frames are safe
                        // to skip; this keeps the preview within a frame of the
                        // worker even when the UI thread is briefly busy.
                        while let Ok(later) = handle_events.try_recv() {
                            match later {
                                UiEvent::Updated => continue,
                                UiEvent::Done { width, height, bgra } => {
                                    done = Some((width, height, bgra));
                                    break;
                                }
                            }
                        }
                        if done.is_some() { break; }
                        let snap = state2.lock().map(|s| s.clone()).unwrap_or_default();
                        let _ = weak.update(cx, |v, cx| { v.snapshot = snap.clone(); cx.notify(); });
                        if let Some(w) = panel_view.lock().unwrap().clone() {
                            let _ = w.update(cx, |v, cx| { v.snapshot = snap; cx.notify(); });
                        }
                    }
                    UiEvent::Done { width, height, bgra } => { done = Some((width, height, bgra)); break; }
                }
            }
            if let Some(h) = panel_win.lock().unwrap().take() {
                let _ = h.update(cx, |_, window, _| window.remove_window());
            }
            *panel_view.lock().unwrap() = None;
            if let Some(h) = overlay_close {
                let r = h.update(cx, |_, window, _| {
                    // Hide at the OS level first so the full-screen capture
                    // overlay can never keep covering the desktop, then let
                    // GPUI tear the window down.
                    if let Some(hwnd) = crate::platform::win::hwnd(window) {
                        unsafe {
                            use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, ShowWindow, SW_HIDE};
                            let _ = ShowWindow(hwnd, SW_HIDE);
                            let _hidden = !IsWindowVisible(hwnd).as_bool();
                        }
                    }
                    window.remove_window();
                });
                if r.is_err() {
                    crate::platform::log::write("longshot: overlay close update failed");
                }
            }
            if let Some((width, height, bgra)) = done {
                let mut hwnd_close = None;
                let _ = weak.update(cx, |v, cx| {
                    v.finished = true;
                    hwnd_close = v.handle;
                    cx.notify();
                });
                if let Some(h) = hwnd_close {
                    let _ = h.update(cx, |_, window, _| window.remove_window());
                }
                let _ = cx.update(|cx| start_viewer(width, height, bgra, cx));
            } else {
                // Cancelled: close the bar window.
                let mut hwnd_close = None;
                let _ = weak.update(cx, |v, cx| { hwnd_close = v.handle; cx.notify(); });
                if let Some(h) = hwnd_close { let _ = h.update(cx, |_, window, _| window.remove_window()); }
            }
        }).detach();
        view
    });
    if let Err(err) = result {
        crate::platform::log::write(&format!("longshot: open_window failed: {err:?}"));
        let _ = cmd_tx.try_send(LsCmd::Cancel);
    } else {
        crate::platform::log::write(&format!("longshot: started region=({},{},{},{})", l, t, r, b));
    }
}

// ---------------------------------------------------------------------------
// Viewer window (simplified but functional)
// ---------------------------------------------------------------------------

struct ViewerView {
    focus: FocusHandle,
    image: Arc<gpui::RenderImage>,
    bgra: Vec<u8>,
    width: f32,
    height: f32,
    /// Scroll offset in image pixels.
    scroll_y: f32,
    zoom: f32, // 1.0 = fit width
    dragging: Option<(f32, f32)>,
    done: bool,
}

impl ViewerView {
    fn clamp_scroll(&mut self, view_h: f32) {
        let scale = self.fit_scale();
        let total = self.height * scale * self.zoom;
        let max = (total - view_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max);
    }
    fn fit_scale(&self) -> f32 { 1.0 }
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.done = true;
        window.remove_window();
        cx.notify();
    }
    fn save(&self) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        if let Some(path) = crate::platform::dialog::save_png(&format!("longshot-{}.png", stamp)) {
            let rgba = crate::screenshot::session::bgra_to_rgba(&self.bgra);
            if let Ok(bytes) = crate::screenshot::export::encode(&rgba, self.width as u32, self.height as u32, crate::screenshot::export::ImageFormat::Png) {
                if std::fs::write(&path, &bytes).is_ok() {
                    crate::platform::log::write(&format!("longshot: saved {}", path.display()));
                }
            }
        }
    }
    fn copy(&self) {
        match crate::screenshot::export::publish_to_clipboard(&self.bgra, self.width as u32, self.height as u32, None) {
            Ok(()) => crate::platform::log::write(&format!("longshot: copied {}x{}", self.width, self.height)),
            Err(err) => crate::platform::log::write(&format!("longshot: copy failed: {err}")),
        }
    }
}

impl Focusable for ViewerView {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

impl Render for ViewerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wv = window.bounds().size.width / px(1.0);
        let hv = window.bounds().size.height / px(1.0) - 40.0;
        self.clamp_scroll(hv);
        let scale = (wv / self.width).min(4.0) * self.zoom;
        let disp_w = self.width * scale;
        let disp_h = self.height * scale;
        let scroll_y = self.scroll_y;
        let image = self.image.clone();
        let width = self.width;
        let height = self.height;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgba(0x202020FF))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let control = event.keystroke.modifiers.control;
                if key == "escape" { this.close(window, cx); }
                if control && key == "c" { this.copy(); }
                if control && key == "s" { this.save(); }
            }))
            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, window, cx| {
                let delta = match &event.delta {
                    gpui::ScrollDelta::Lines(p) => p.y,
                    gpui::ScrollDelta::Pixels(p) => p.y / px(40.0),
                };
                if event.modifiers.control {
                    let factor = if delta > 0.0 { 1.15 } else { 1.0 / 1.15 };
                    this.zoom = (this.zoom * factor).clamp(0.25, 4.0);
                } else {
                    this.scroll_y -= delta * 80.0;
                }
                let hv = window.bounds().size.height / px(1.0) - 40.0;
                this.clamp_scroll(hv);
                cx.notify();
            }))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, event: &gpui::MouseDownEvent, _w, cx| {
                this.dragging = Some((event.position.x / px(1.0), event.position.y / px(1.0)));
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                if let Some((_, last_y)) = this.dragging {
                    let y = event.position.y / px(1.0);
                    let dy = y - last_y;
                    let wv = window.bounds().size.width / px(1.0);
                    let scale = (wv / this.width).min(4.0) * this.zoom;
                    let _ = scale;
                    this.scroll_y -= dy;
                    this.dragging = Some((event.position.x / px(1.0), y));
                    let hv = window.bounds().size.height / px(1.0) - 40.0;
                    this.clamp_scroll(hv);
                    cx.notify();
                }
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|this, _ev: &gpui::MouseUpEvent, _w, cx| {
                this.dragging = None;
                cx.notify();
            }))
            .child(
                div()
                    .h(px(40.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .bg(rgba(0xF7F7F7FF))
                    .border_b_1()
                    .border_color(rgba(0xD0D0D0FF))
                    .text_size(px(12.))
                    .text_color(rgba(0x1F2937FF))
                    .child(format!("长截图 {} × {} · 滚轮滚动 · Ctrl+滚轮缩放 · 拖动平移", width as i32, height as i32))
                    .child(div().flex_1())
                    .child(
                        div().id("ls-copy").h(px(26.)).px(px(10.)).flex().items_center().rounded(px(4.)).border_1()
                            .border_color(rgba(0xDDDDDDFF)).bg(rgba(0xFFFFFFFFu32 << 8 | 0xFF)).cursor_pointer()
                            .child("复制")
                            .on_click(cx.listener(|this, _ev: &gpui::ClickEvent, _w, _cx| { this.copy(); })),
                    )
                    .child(
                        div().id("ls-save").h(px(26.)).px(px(10.)).flex().items_center().rounded(px(4.)).bg(rgba(0x0078D4FF)).text_color(rgba(0xFFFFFFFF))
                            .cursor_pointer()
                            .child("保存 PNG")
                            .on_click(cx.listener(|this, _ev: &gpui::ClickEvent, _w, _cx| { this.save(); })),
                    )
                    .child(
                        div().id("ls-close").h(px(26.)).px(px(10.)).flex().items_center().rounded(px(4.)).border_1()
                            .border_color(rgba(0xDDDDDDFF)).bg(rgba(0xFFFFFFFFu32 << 8 | 0xFF)).cursor_pointer()
                            .child("关闭")
                            .on_click(cx.listener(|this, _ev: &gpui::ClickEvent, window, cx| { this.close(window, cx); })),
                    ),
            )
            .child(
                canvas(
                    move |_bounds, _window, _cx| (image, disp_w, disp_h, scroll_y, scale),
                    move |bounds, (image, disp_w, disp_h, scroll_y, scale), window, _cx| {
                        let origin = point(bounds.origin.x + px(((bounds.size.width / px(1.0) - disp_w).max(0.0)) / 2.0),
                            bounds.origin.y + px(40.0) - px(scroll_y));
                        let dst = Bounds { origin, size: size(px(disp_w), px(disp_h)) };
                        let _ = scale;
                        let _ = window.paint_image(dst, gpui::Corners::default(), image, 0, false);
                    },
                )
                .flex_1()
                .size_full(),
            )
    }
}

pub fn start_viewer(width: i32, height: i32, bgra: Vec<u8>, cx: &mut App) {
    if width <= 0 || height <= 0 { return; }
    let rgba: image::RgbaImage = match image::ImageBuffer::from_raw(width as u32, height as u32, bgra.clone()) {
        Some(img) => img,
        None => return,
    };
    let image = Arc::new(gpui::RenderImage::new(SmallVec::from_elem(ImageFrame::new(rgba), 1)));
    let work = work_area_for((0, 0, 1920, 1080));
    let max_w = (work.2 - work.0 - 80).max(400) as f32;
    let max_h = (work.3 - work.1 - 100).max(300) as f32;
    let win_w = (width as f32).min(max_w).max(480.0);
    let win_h = ((height as f32 * (win_w / width as f32)) + 40.0).min(max_h).max(320.0);
    let x = work.0 + ((work.2 - work.0) as f32 - win_w) as i32 / 2;
    let y = work.1 + ((work.3 - work.1) as f32 - win_h) as i32 / 2;
    let bounds = Bounds { origin: point(px(x as f32), px(y as f32)), size: size(px(win_w), px(win_h)) };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("claunch2-longshot-viewer".to_string()),
        ..Default::default()
    };
    let result = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| ViewerView {
            focus: cx.focus_handle(),
            image,
            bgra,
            width: width as f32,
            height: height as f32,
            scroll_y: 0.0,
            zoom: 1.0,
            dragging: None,
            done: false,
        });
        window.focus(&view.read(cx).focus_handle(cx));
        // LumaShot's viewer is a normal overlapped window (not topmost), so
        // the native Save dialog and system prompts are never hidden behind it.
        view
    });
    if let Err(err) = result {
        crate::platform::log::write(&format!("longshot viewer: open_window failed: {err:?}"));
    } else {
        crate::platform::log::write(&format!("longshot viewer: opened {}x{}", width, height));
    }
}
