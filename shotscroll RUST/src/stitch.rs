use crate::capture::ScrollDirection;
use image::{DynamicImage, GenericImageView, GrayImage, RgbaImage};
use std::path::PathBuf;
use std::sync::Mutex;

pub const BUILD_ID: &str = "scrollshot-diag-2026-12-11-v5";

static DIAG_LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LAST_CANDS: Mutex<Vec<(u32, f32, f32)>> = Mutex::new(Vec::new());

#[derive(Clone, Debug)]
pub struct DiagOptions {
    pub path: PathBuf,
    pub screen_res: (u32, u32),
}

pub fn diag_push(line: &str) {
    if let Ok(mut v) = DIAG_LINES.lock() {
        v.push(line.to_string());
    }
}

fn diag_clear() {
    if let Ok(mut v) = DIAG_LINES.lock() {
        v.clear();
    }
}

fn last_cands_snapshot() -> Vec<(u32, f32, f32)> {
    LAST_CANDS.lock().map(|v| v.clone()).unwrap_or_default()
}

fn diag_write_summary(
    opts: Option<&DiagOptions>,
    slices: &[DynamicImage],
    result_dims: Option<(u32, u32)>,
) {
    let Some(opts) = opts else {
        return;
    };
    let mut out = Vec::new();
    out.push(format!("BUILD: {}", BUILD_ID));
    out.push(format!(
        "Rozdzielczość ekranu: {}x{}",
        opts.screen_res.0, opts.screen_res.1
    ));
    match result_dims {
        Some((w, h)) => out.push(format!("Rozdzielczość całego zrzutu: {}x{}", w, h)),
        None => out.push("Rozdzielczość całego zrzutu: brak (nie udało się skleić)".to_string()),
    }
    out.push(format!("Ilość części: {}", slices.len()));
    for (idx, s) in slices.iter().enumerate() {
        out.push(format!("  Część {}: {}x{}", idx, s.width(), s.height()));
    }
    out.push("--- Szczegóły sklejania ---".to_string());
    let lines = DIAG_LINES.lock().map(|v| v.clone()).unwrap_or_default();
    out.extend(lines);
    let _ = std::fs::write(&opts.path, out.join("\n"));
}

pub fn write_error_diag(opts: Option<&DiagOptions>, err: &str) {
    let Some(opts) = opts else {
        return;
    };
    let lines = [
        format!("BUILD: {}", BUILD_ID),
        format!(
            "Rozdzielczość ekranu: {}x{}",
            opts.screen_res.0, opts.screen_res.1
        ),
        "Rozdzielczość całego zrzutu: brak (błąd / przerwano)".to_string(),
        "Ilość części: 0".to_string(),
        format!("Błąd: {}", err),
    ];
    let _ = std::fs::write(&opts.path, lines.join("\n"));
}

#[derive(Clone, Copy)]
pub struct StitchConfig {
    pub min_overlap_ratio: f32,
    pub max_overlap_ratio: f32,
    pub max_error: f32,
}

impl Default for StitchConfig {
    fn default() -> Self {
        Self {
            min_overlap_ratio: 0.03,
            max_overlap_ratio: 0.99,
            max_error: 12.0,
        }
    }
}

fn transpose_gray(img: &GrayImage) -> GrayImage {
    let w = img.width() as usize;
    let h = img.height() as usize;
    let src = img.as_raw();
    let mut dst = vec![0u8; w * h];
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        for x in 0..w {
            dst[x * h + y] = row[x];
        }
    }
    GrayImage::from_raw(h as u32, w as u32, dst).unwrap()
}

fn default_vertical_band(w: u32) -> (u32, u32) {
    let x0 = (w * 3) / 100;
    let x1 = ((w * 90) / 100).max(x0 + 6).min(w);
    (x0, x1)
}

fn detect_active_band(prev_t: &GrayImage, curr_t: &GrayImage) -> (u32, u32) {
    let w = prev_t.width().min(curr_t.width());
    let h = prev_t.height().min(curr_t.height());
    let def_x0 = (w * 3) / 100;
    let def_x1 = ((w * 92) / 100).max(def_x0 + 6).min(w);
    if w < 30 || h < 20 {
        return (def_x0, def_x1);
    }

    let y0 = (h * 10) / 100;
    let y1 = ((h * 90) / 100).max(y0 + 1);

    let col_diff = |x: u32| -> f32 {
        let mut sum = 0u64;
        let mut n = 0u64;
        let mut y = y0;
        while y < y1 {
            sum += prev_t.get_pixel(x, y)[0].abs_diff(curr_t.get_pixel(x, y)[0]) as u64;
            n += 1;
            y += 4;
        }
        if n == 0 { 0.0 } else { sum as f32 / n as f32 }
    };

    let mut top = None;
    let mut streak = 0u32;
    for x in 0..w {
        if col_diff(x) > 3.0 {
            streak += 1;
            if streak >= 3 {
                top = Some(x.saturating_sub(2));
                break;
            }
        } else {
            streak = 0;
        }
    }

    let Some(t) = top else {
        return (def_x0, def_x1);
    };

    let mut bot = w;
    streak = 0;
    for x in (0..w).rev() {
        if col_diff(x) > 3.0 {
            streak += 1;
            if streak >= 3 {
                bot = (x + 3).min(w);
                break;
            }
        } else {
            streak = 0;
        }
    }

    let a = t;
    let b = bot.min((w * 98) / 100);
    if b > a + (w / 5).max(20) {
        (a, b)
    } else {
        (def_x0, def_x1)
    }
}

struct CoarseImage {
    cols: usize,
    rows: usize,
    data: Vec<u8>,
    tex: Vec<f32>,
}

impl CoarseImage {
    fn from_gray_band(gray: &GrayImage, bx0: u32, bx1: u32) -> Self {
        let w = gray.width() as usize;
        let h = gray.height() as usize;
        let x0 = (bx0 as usize).min(w.saturating_sub(1));
        let x1 = (bx1 as usize).max(x0 + 1).min(w);
        let span = x1 - x0;
        let max_cols = if h > 1500 { 64 } else { 128 };
        let cols = span.min(max_cols).max(1);
        let rows = h.max(1);

        let mut raw = vec![0u8; rows * cols];
        for y in 0..rows {
            for cx in 0..cols {
                let x_a = x0 + (cx * span) / cols;
                let x_b = (x0 + ((cx + 1) * span) / cols).max(x_a + 1).min(x1);
                let step_x = ((x_b - x_a) / 4).max(1);
                let mut sum = 0u32;
                let mut cnt = 0u32;
                let mut x = x_a;
                while x < x_b {
                    sum += gray.get_pixel(x as u32, y as u32)[0] as u32;
                    cnt += 1;
                    x += step_x;
                }
                raw[y * cols + cx] = if cnt > 0 { (sum / cnt) as u8 } else { 255 };
            }
        }

        let mut data = vec![0u8; rows * cols];
        for y in 0..rows {
            let y_up = y.saturating_sub(1);
            let y_dn = (y + 1).min(rows - 1);
            for cx in 0..cols {
                let a = raw[y_up * cols + cx] as u32;
                let b = raw[y * cols + cx] as u32;
                let c = raw[y_dn * cols + cx] as u32;
                data[y * cols + cx] = ((a + 2 * b + c) / 4) as u8;
            }
        }

        let mut tex = vec![0.0f32; rows];
        for y in 0..rows {
            let row = &data[y * cols..(y + 1) * cols];
            let mut h_grad = 0u32;
            for cx in 1..cols {
                h_grad += row[cx].abs_diff(row[cx - 1]) as u32;
            }
            let mut v_grad = 0u32;
            if y > 0 {
                let prev_row = &data[(y - 1) * cols..y * cols];
                for cx in 0..cols {
                    v_grad += row[cx].abs_diff(prev_row[cx]) as u32;
                }
            }
            let hg = if cols > 1 { h_grad as f32 / (cols - 1) as f32 } else { 0.0 };
            let vg = v_grad as f32 / cols as f32;
            tex[y] = vg * 1.5 + hg * 0.15;
        }

        Self { cols, rows, data, tex }
    }

    #[inline]
    fn row(&self, y: usize) -> &[u8] {
        &self.data[y * self.cols..(y + 1) * self.cols]
    }
}

#[inline]
fn coarse_row_diff(a: &[u8], b: &[u8]) -> f32 {
    let len = a.len();
    let chunk = (len / 4).max(1);
    let mut total_sum = 0u32;
    let mut max_chunk = 0.0f32;
    for c in 0..4 {
        let s = c * chunk;
        let e = if c == 3 { len } else { (s + chunk).min(len) };
        if e <= s {
            continue;
        }
        let mut c_sum = 0u32;
        for i in s..e {
            c_sum += a[i].abs_diff(b[i]) as u32;
        }
        total_sum += c_sum;
        let cd = c_sum as f32 / (e - s) as f32;
        if cd > max_chunk {
            max_chunk = cd;
        }
    }
    let mean = total_sum as f32 / len as f32;
    mean.max(max_chunk * 0.72)
}

#[inline]
fn coarse_row_diff_trimmed(a: &[u8], b: &[u8]) -> f32 {
    let len = a.len();
    let chunk = (len / 4).max(1);
    let mut cds = [0.0f32; 4];
    for c in 0..4 {
        let s = c * chunk;
        let e = if c == 3 { len } else { (s + chunk).min(len) };
        if e <= s {
            continue;
        }
        let mut c_sum = 0u32;
        for i in s..e {
            c_sum += a[i].abs_diff(b[i]) as u32;
        }
        cds[c] = c_sum as f32 / (e - s) as f32;
    }
    cds.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    let mean3 = (cds[0] + cds[1] + cds[2]) / 3.0;
    mean3.max(cds[2] * 0.72)
}

struct ShiftMatch {
    shift: u32,
    y_a: u32,
    y_b: u32,
    err: f32,
    coverage: f32,
    tex_coverage: f32,
}

fn full_band_diff_inner(
    prev: &GrayImage,
    curr: &GrayImage,
    y_a: u32,
    y_b: u32,
    shift: i32,
    bx0: u32,
    bx1: u32,
    allow_one_outlier: bool,
) -> f32 {
    if shift <= 0 {
        return f32::MAX;
    }
    let shift_u = shift as u32;
    let w = prev.width().min(curr.width());
    if y_a >= y_b || y_b + shift_u > prev.height() || y_b > curr.height() {
        return f32::MAX;
    }
    let span = y_b - y_a;
    let step_y = (span / 160).max(1);
    let x0 = bx0.min(w.saturating_sub(6));
    let x1 = bx1.max(x0 + 6).min(w);
    let chunk_w = ((x1 - x0) / 6).max(1);

    let mut total_sum = 0u64;
    let mut total_n = 0u64;
    let mut chunk_sums = [0u64; 6];
    let mut chunk_ns = [0u64; 6];

    let mut y = y_a;
    while y < y_b {
        let py = y + shift_u;
        for c in 0..6u32 {
            let cx0 = x0 + c * chunk_w;
            let cx1 = if c == 5 { x1 } else { (cx0 + chunk_w).min(x1) };
            let mut x = cx0;
            while x < cx1 {
                let d = prev.get_pixel(x, py)[0].abs_diff(curr.get_pixel(x, y)[0]) as u64;
                total_sum += d;
                total_n += 1;
                chunk_sums[c as usize] += d;
                chunk_ns[c as usize] += 1;
                x += 2;
            }
        }
        y += step_y;
    }
    if total_n == 0 {
        return f32::MAX;
    }
    let mut cds = [0.0f32; 6];
    let mut valid = 0usize;
    for c in 0..6 {
        if chunk_ns[c] > 0 {
            cds[valid] = chunk_sums[c] as f32 / chunk_ns[c] as f32;
            valid += 1;
        }
    }
    if valid == 0 {
        return f32::MAX;
    }
    if allow_one_outlier && valid >= 5 {
        cds[..valid].sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let keep = valid - 1;
        let mean_kept: f32 = cds[..keep].iter().sum::<f32>() / keep as f32;
        return mean_kept.max(cds[keep - 1] * 0.72);
    }
    let mean = total_sum as f32 / total_n as f32;
    let max_chunk = cds[..valid].iter().copied().fold(0.0f32, f32::max);
    mean.max(max_chunk * 0.72)
}

fn full_band_diff(
    prev: &GrayImage,
    curr: &GrayImage,
    y_a: u32,
    y_b: u32,
    shift: i32,
    bx0: u32,
    bx1: u32,
) -> f32 {
    full_band_diff_inner(prev, curr, y_a, y_b, shift, bx0, bx1, false)
}

fn verify_overlap_coverage_inner(
    prev: &GrayImage,
    curr: &GrayImage,
    shift: u32,
    y_a: u32,
    bx0: u32,
    bx1: u32,
    allow_one_outlier: bool,
) -> (f32, f32) {
    let h = prev.height().min(curr.height());
    let avail = prev.height().saturating_sub(shift).min(h);
    if avail <= y_a + 10 {
        return (1.0, 1.0);
    }
    let span = avail - y_a;
    let step = (span / 100).max(1);
    let mut good = 0u32;
    let mut total = 0u32;
    let mut tex_good = 0u32;
    let mut tex_total = 0u32;
    let mut y = y_a;
    while y < avail {
        let d = if allow_one_outlier {
            row_second_chunk_diff(prev, y + shift, curr, y, bx0, bx1)
        } else {
            row_max_chunk_diff(prev, y + shift, curr, y, bx0, bx1)
        };
        let ok = d < 10.0;
        if ok {
            good += 1;
        }
        total += 1;
        if !is_flat_row(curr, y, bx0, bx1) || !is_flat_row(prev, y + shift, bx0, bx1) {
            if ok {
                tex_good += 1;
            }
            tex_total += 1;
        }
        y += step;
    }
    let cov = if total == 0 { 0.0 } else { good as f32 / total as f32 };
    let tex_cov = if tex_total < 5 {
        cov
    } else {
        tex_good as f32 / tex_total as f32
    };
    (cov, tex_cov)
}

fn verify_overlap_coverage(
    prev: &GrayImage,
    curr: &GrayImage,
    shift: u32,
    y_a: u32,
    bx0: u32,
    bx1: u32,
) -> (f32, f32) {
    verify_overlap_coverage_inner(prev, curr, shift, y_a, bx0, bx1, false)
}

fn row_ink_profile(img: &GrayImage, bx0: u32, bx1: u32) -> Vec<u32> {
    let w = img.width();
    let h = img.height();
    let x0 = bx0.min(w.saturating_sub(1));
    let x1 = bx1.max(x0 + 1).min(w);
    let mut prof = Vec::with_capacity(h as usize);
    for y in 0..h {
        let mut ink: u32 = 0;
        let mut x = x0;
        while x < x1 {
            ink += 255u32 - img.get_pixel(x, y)[0] as u32;
            x += 2;
        }
        prof.push(ink);
    }
    prof
}

fn find_shift_band_core(
    prev: &GrayImage,
    curr: &GrayImage,
    cfg: StitchConfig,
    bx0: u32,
    bx1: u32,
    prefer_shift: Option<u32>,
    allow_one_outlier: bool,
) -> Option<ShiftMatch> {
    let mut cands: Vec<(u32, f32, f32)> = Vec::new();
    let h = prev.height().min(curr.height()) as usize;
    let w = prev.width().min(curr.width()) as usize;
    if h < 40 || w < 20 {
        return None;
    }

    let c_prev = CoarseImage::from_gray_band(prev, bx0, bx1);
    let c_curr = CoarseImage::from_gray_band(curr, bx0, bx1);
    let prof_prev = row_ink_profile(prev, bx0, bx1);
    let prof_curr = row_ink_profile(curr, bx0, bx1);
    let ch = c_prev.rows.min(c_curr.rows);
    if ch < 30 {
        return None;
    }

    let min_overlap_ratio = cfg.min_overlap_ratio.clamp(0.02, 0.5);
    let max_overlap_ratio = cfg.max_overlap_ratio.clamp(0.5, 0.995);
    let min_cs = ((ch as f32 * (1.0 - max_overlap_ratio)).round() as usize).max(4);
    let max_cs = ((ch as f32 * (1.0 - min_overlap_ratio)).round() as usize).min(ch.saturating_sub(16));
    if min_cs > max_cs {
        return None;
    }

    let min_match_len = ((ch as f32 * 0.025).round() as usize).max(16);
    let max_sticky_top = (ch as f32 * 0.42) as usize;
    let max_sticky_bot = (ch as f32 * 0.45) as usize;

    #[derive(Clone, Copy)]
    struct Candidate {
        c_shift: usize,
        seg_a: usize,
        seg_b: usize,
        score: f32,
    }

    let mut candidates: Vec<Candidate> = Vec::with_capacity(max_cs - min_cs + 1);

    let eval_c_shift = |c_shift: usize, out: &mut Vec<Candidate>| {
        let avail = ch - c_shift;
        if avail < min_match_len {
            return;
        }

        let mut cur_score = 0.0f32;
        let mut cur_start = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        let mut best_a = 0usize;
        let mut best_b = 0usize;

        for y in 0..avail {
            let diff = if allow_one_outlier {
                coarse_row_diff_trimmed(c_curr.row(y), c_prev.row(y + c_shift))
            } else {
                coarse_row_diff(c_curr.row(y), c_prev.row(y + c_shift))
            };
            let tex = 0.5 * (c_curr.tex[y] + c_prev.tex[y + c_shift]);
            let s = if diff <= 8.0 {
                (10.0 - diff) * (0.02 + tex.min(24.0) / 8.0)
            } else if diff <= 14.0 {
                0.15
            } else {
                -35.0
            };

            if cur_score <= 0.0 {
                cur_score = s;
                cur_start = y;
            } else {
                cur_score += s;
            }

            if cur_score > best_score {
                best_score = cur_score;
                best_a = cur_start;
                best_b = y + 1;
            }
        }

        let len = best_b.saturating_sub(best_a);
        if len < min_match_len || best_score <= 0.0 {
            return;
        }
        if best_a > max_sticky_top {
            return;
        }
        let bot_gap = avail.saturating_sub(best_b);
        if bot_gap > max_sticky_bot {
            return;
        }

        out.push(Candidate {
            c_shift,
            seg_a: best_a,
            seg_b: best_b,
            score: best_score,
        });
    };

    let step = if ch <= 2400 { 1 } else { 2 };
    for c_shift in (min_cs..=max_cs).step_by(step) {
        eval_c_shift(c_shift, &mut candidates);
    }
    if step > 1 {
        if let Some(p) = prefer_shift {
            let lo = (p as usize).saturating_sub(16).max(min_cs);
            let hi = (p as usize + 16).min(max_cs);
            for c_shift in lo..=hi {
                if (c_shift - min_cs) % step != 0 {
                    eval_c_shift(c_shift, &mut candidates);
                }
            }
        }
    }

    if candidates.is_empty() {
        return None;
    }

    let near_prefer = prefer_shift.and_then(|p| {
        let pu = p as usize;
        candidates
            .iter()
            .min_by_key(|c| c.c_shift.abs_diff(pu))
            .filter(|c| c.c_shift.abs_diff(pu) <= 8)
            .copied()
    });

    candidates.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));

    let mut peaks: Vec<Candidate> = Vec::with_capacity(16);
    for cand in candidates {
        if peaks.iter().all(|p| p.c_shift.abs_diff(cand.c_shift) > 8) {
            peaks.push(cand);
            if peaks.len() >= 16 {
                break;
            }
        }
    }
    if let Some(near) = near_prefer {
        if peaks.iter().all(|q| q.c_shift.abs_diff(near.c_shift) > 8) {
            peaks.push(near);
        }
    }

    let err_limit = if allow_one_outlier {
        cfg.max_error.min(5.0)
    } else {
        cfg.max_error
    };
    let mut best_full: Option<(f32, ShiftMatch)> = None;

    for peak in peaks {
        let approx = peak.c_shift as i32;
        let raw_ya = peak.seg_a as u32;
        let raw_yb = (peak.seg_b as u32).min(h as u32);
        let seg_h = raw_yb.saturating_sub(raw_ya);
        let margin = (seg_h / 8).clamp(2, 12);
        let y_a = raw_ya + margin;
        let y_b = raw_yb.saturating_sub(margin);
        if y_a >= y_b {
            continue;
        }

        let mut local_best_shift = approx;
        let mut local_best_err = f32::MAX;
        for delta in -8..=8 {
            let s = approx + delta;
            let err = full_band_diff_inner(prev, curr, y_a, y_b, s, bx0, bx1, allow_one_outlier);
            if err < local_best_err {
                local_best_err = err;
                local_best_shift = s;
            }
        }

        if local_best_err <= err_limit && local_best_shift > 0 {
            let s_u = local_best_shift as u32;
            let mut prof_diff: u64 = 0;
            let mut prof_ink: u64 = 0;
            let mut prof_n: u64 = 0;
            {
                let mut yy = y_a;
                while yy < y_b {
                    let py = yy as i32 + local_best_shift;
                    if py >= 0 {
                        let py_u = py as usize;
                        let cy_u = yy as usize;
                        if py_u < prof_prev.len() && cy_u < prof_curr.len() {
                            prof_diff += (prof_curr[cy_u] as i64 - prof_prev[py_u] as i64)
                                .unsigned_abs() as u64;
                            prof_ink += prof_curr[cy_u] as u64 + prof_prev[py_u] as u64;
                            prof_n += 1;
                        }
                    }
                    yy += 1;
                }
            }
            let prof_rel = if prof_n > 0 && prof_ink > 0 {
                (prof_diff as f32 * 2.0) / prof_ink as f32
            } else {
                0.0
            };
            let (coverage, tex_coverage) = verify_overlap_coverage_inner(
                prev,
                curr,
                s_u,
                y_a,
                bx0,
                bx1,
                allow_one_outlier,
            );
            let (min_cov, min_tex_cov) = if allow_one_outlier {
                (0.65, 0.55)
            } else {
                (0.45, 0.35)
            };
            if coverage < min_cov || tex_coverage < min_tex_cov {
                continue;
            }
            let mut quality =
                (peak.score * coverage * coverage * tex_coverage) / (1.0 + local_best_err * 3.0);
            if let Some(p) = prefer_shift {
                let d = (s_u as f32 - p as f32).abs();
                quality /= 1.0 + d.min(60.0) / 25.0;
            }
            let h_f = prev.height() as f32;
            if h_f > 0.0 {
                let overlap_frac = ((h_f - s_u as f32) / h_f).clamp(0.0, 1.0);
                quality *= overlap_frac;
            }
            if !allow_one_outlier {
                quality /= 1.0 + prof_rel * 8.0;
            } else {
                quality /= 1.0 + prof_rel * 2.0;
            }
            cands.push((s_u, local_best_err, quality));
            let replace = match &best_full {
                None => true,
                Some((best_q, _)) => quality > *best_q,
            };
            if replace {
                best_full = Some((
                    quality,
                    ShiftMatch {
                        shift: s_u,
                        y_a,
                        y_b,
                        err: local_best_err,
                        coverage,
                        tex_coverage,
                    },
                ));
            }
        }
    }

    cands.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    cands.truncate(5);
    if let Ok(mut lc) = LAST_CANDS.lock() {
        *lc = cands;
    }

    best_full.map(|(_, m)| m)
}

fn find_shift_band(
    prev: &GrayImage,
    curr: &GrayImage,
    cfg: StitchConfig,
    bx0: u32,
    bx1: u32,
    prefer_shift: Option<u32>,
) -> Option<ShiftMatch> {
    find_shift_band_core(prev, curr, cfg, bx0, bx1, prefer_shift, false)
}

pub fn measure_shift(prev: &DynamicImage, curr: &DynamicImage, dir: ScrollDirection) -> Option<u32> {
    let (prev_gray, curr_gray, bx0, bx1) = match dir {
        ScrollDirection::Vertical => {
            let p = prev.to_luma8();
            let c = curr.to_luma8();
            let (x0, x1) = default_vertical_band(p.width().min(c.width()));
            (p, c, x0, x1)
        }
        ScrollDirection::Horizontal => {
            let p = transpose_gray(&prev.to_luma8());
            let c = transpose_gray(&curr.to_luma8());
            let (x0, x1) = detect_active_band(&p, &c);
            (p, c, x0, x1)
        }
    };
    find_shift_band(&prev_gray, &curr_gray, StitchConfig::default(), bx0, bx1, None).map(|m| m.shift)
}

fn row_chunk_diffs(
    prev: &GrayImage,
    py: u32,
    curr: &GrayImage,
    cy: u32,
    bx0: u32,
    bx1: u32,
) -> Option<[f32; 4]> {
    let w = prev.width().min(curr.width());
    if py >= prev.height() || cy >= curr.height() || w < 20 {
        return None;
    }
    let x_start = bx0.min(w.saturating_sub(4));
    let x_end = bx1.max(x_start + 4).min(w);
    let chunk_w = ((x_end - x_start) / 4).max(1);
    let mut diffs = [0.0f32; 4];

    for c in 0..4 {
        let cx0 = x_start + c * chunk_w;
        let cx1 = if c == 3 { x_end } else { (cx0 + chunk_w).min(x_end) };
        let mut sum = 0u64;
        let mut n = 0u64;
        let mut x = cx0;
        while x < cx1 {
            sum += prev.get_pixel(x, py)[0].abs_diff(curr.get_pixel(x, cy)[0]) as u64;
            n += 1;
            x += 2;
        }
        if n > 0 {
            diffs[c as usize] = sum as f32 / n as f32;
        }
    }
    Some(diffs)
}

fn row_max_chunk_diff(
    prev: &GrayImage,
    py: u32,
    curr: &GrayImage,
    cy: u32,
    bx0: u32,
    bx1: u32,
) -> f32 {
    let Some(diffs) = row_chunk_diffs(prev, py, curr, cy, bx0, bx1) else {
        return f32::MAX;
    };
    diffs.into_iter().fold(0.0f32, f32::max)
}

fn row_second_chunk_diff(
    prev: &GrayImage,
    py: u32,
    curr: &GrayImage,
    cy: u32,
    bx0: u32,
    bx1: u32,
) -> f32 {
    let Some(mut diffs) = row_chunk_diffs(prev, py, curr, cy, bx0, bx1) else {
        return f32::MAX;
    };
    diffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    diffs[2]
}

fn find_header_end(
    prev: &GrayImage,
    curr: &GrayImage,
    m: &ShiftMatch,
    bx0: u32,
    bx1: u32,
) -> u32 {
    let h_limit = prev.height().saturating_sub(m.shift).min(curr.height());
    if h_limit == 0 {
        return 0;
    }
    let mut y_cur = ((m.y_a + m.y_b) / 2).min(h_limit - 1) as i32;
    let mut last_good = y_cur as u32;
    let mut bad_run = 0u32;
    let mut good_streak = 0u32;

    while y_cur >= 0 {
        let y = y_cur as u32;
        let d = row_max_chunk_diff(prev, y + m.shift, curr, y, bx0, bx1);
        if d < 10.0 {
            good_streak += 1;
            if bad_run == 0 || good_streak >= 4 {
                last_good = y;
                bad_run = 0;
            }
            y_cur -= 1;
        } else {
            good_streak = 0;
            bad_run += 1;
            if bad_run >= 3 {
                let mut found_above: Option<i32> = None;
                let mut streak = 0u32;
                let stop_y = (y_cur - 380).max(0);
                let mut probe = y_cur - 1;
                while probe >= stop_y {
                    let pd = row_max_chunk_diff(prev, probe as u32 + m.shift, curr, probe as u32, bx0, bx1);
                    if pd < 10.0 {
                        streak += 1;
                        if streak >= 12 {
                            found_above = Some(probe + 11);
                            break;
                        }
                    } else {
                        streak = 0;
                    }
                    probe -= 1;
                }
                if let Some(resume_y) = found_above {
                    y_cur = resume_y;
                    bad_run = 0;
                    good_streak = 12;
                    last_good = resume_y as u32;
                    continue;
                } else {
                    break;
                }
            }
            y_cur -= 1;
        }
    }
    last_good
}

fn find_footer_trim(
    prev: &GrayImage,
    curr: &GrayImage,
    m: &ShiftMatch,
    bx0: u32,
    bx1: u32,
) -> u32 {
    let h_prev = prev.height();
    let h_limit = h_prev.saturating_sub(m.shift).min(curr.height());
    if h_limit == 0 {
        return 0;
    }
    let y_mid = ((m.y_a + m.y_b) / 2).min(h_limit - 1);
    let mut last_good_curr = y_mid;
    let mut bad_run = 0u32;
    let mut good_streak = 0u32;

    for y in y_mid..h_limit {
        let d = row_max_chunk_diff(prev, y + m.shift, curr, y, bx0, bx1);
        if d < 10.0 {
            good_streak += 1;
            if bad_run == 0 || good_streak >= 4 {
                last_good_curr = y;
                bad_run = 0;
            }
        } else {
            good_streak = 0;
            bad_run += 1;
            if bad_run >= 3 {
                break;
            }
        }
    }

    let last_good_prev = last_good_curr + m.shift;
    if last_good_prev + 1 >= h_prev {
        return 0;
    }

    let footer_start = last_good_prev + 1;
    if footer_start < (h_prev * 65) / 100 {
        return 0;
    }
    let max_footer = h_prev.min(curr.height());
    if footer_start >= max_footer {
        return 0;
    }
    let mut diff_sum = 0.0f32;
    let mut cnt = 0u32;
    let mut static_cnt = 0u32;
    for y in footer_start..max_footer {
        let d = row_max_chunk_diff(prev, y, curr, y, bx0, bx1);
        diff_sum += d;
        if d < 4.0 {
            static_cnt += 1;
        }
        cnt += 1;
    }
    if cnt > 0
        && (diff_sum / cnt as f32) < 2.5
        && (static_cnt as f32 / cnt as f32) >= 0.85
    {
        h_prev - footer_start
    } else {
        0
    }
}

fn is_flat_row(gray: &GrayImage, y: u32, bx0: u32, bx1: u32) -> bool {
    if y >= gray.height() {
        return false;
    }
    let w = gray.width();
    let x0 = bx0.min(w.saturating_sub(4));
    let x1 = bx1.max(x0 + 4).min(w);
    let mut grad_sum = 0u32;
    let mut n = 0u32;
    let mut prev_v = gray.get_pixel(x0, y)[0];
    let mut x = x0 + 2;
    while x < x1 {
        let v = gray.get_pixel(x, y)[0];
        grad_sum += v.abs_diff(prev_v) as u32;
        prev_v = v;
        n += 1;
        x += 2;
    }
    if n == 0 {
        return false;
    }
    (grad_sum as f32 / n as f32) < 1.2
}

fn is_flat_matching_row(
    prev: &GrayImage,
    py: u32,
    curr: &GrayImage,
    cy: u32,
    bx0: u32,
    bx1: u32,
) -> bool {
    is_flat_row(prev, py, bx0, bx1)
        && is_flat_row(curr, cy, bx0, bx1)
        && row_max_chunk_diff(prev, py, curr, cy, bx0, bx1) < 4.0
}

fn detect_sticky_header_fallback(prev: &GrayImage, curr: &GrayImage, bx0: u32, bx1: u32) -> u32 {
    let w = prev.width().min(curr.width());
    let h = prev.height().min(curr.height());
    let x0 = bx0.max((w * 12) / 100).min(w.saturating_sub(1));
    let x1 = bx1.min((w * 88) / 100).max(x0 + 1).min(w);
    let max_check = (h * 38 / 100).min(h);

    let mut static_end = 0u32;
    let mut match_run = 0u32;
    let mut bad_run = 0u32;

    for y in 0..max_check {
        let mut diff_sum: u64 = 0;
        let mut n: u64 = 0;
        let mut x = x0;
        while x < x1 {
            diff_sum += prev.get_pixel(x, y)[0].abs_diff(curr.get_pixel(x, y)[0]) as u64;
            n += 1;
            x += 4;
        }
        let avg = if n == 0 { 999.0 } else { diff_sum as f32 / n as f32 };
        if avg < 3.0 {
            match_run += 1;
            bad_run = 0;
            if match_run >= 12 {
                static_end = y + 1;
            }
        } else {
            bad_run += 1;
            if static_end > 0 && bad_run >= 14 {
                break;
            }
            if bad_run >= 14 {
                match_run = 0;
            }
        }
    }

    if static_end == 0 {
        return 0;
    }

    let mut has_non_flat = false;
    for y in 0..static_end {
        if !is_flat_row(curr, y, bx0, bx1) {
            has_non_flat = true;
            break;
        }
    }
    if !has_non_flat {
        return 0;
    }

    for y in static_end..(static_end + 28).min(h) {
        if is_flat_row(curr, y, bx0, bx1) {
            return y;
        }
    }
    (static_end + 8).min(h)
}

fn median_u32(v: &[u32]) -> Option<u32> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    Some(s[s.len() / 2])
}

fn correct_shift_by_new_content(
    prev: &GrayImage,
    curr: &GrayImage,
    prev_end: u32,
    curr_ext: u32,
    m: &ShiftMatch,
    header_end: u32,
    bx0: u32,
    bx1: u32,
) -> u32 {
    if m.err < 1.5
        && m.coverage >= 0.85
        && m.tex_coverage >= 0.85
        && m.y_b.saturating_sub(m.y_a) >= curr_ext / 4
    {
        return m.shift;
    }

    let measured = m.shift;
    let curr_cut = prev_end.saturating_sub(measured);
    if curr_cut >= curr_ext {
        return measured;
    }
    let prof_prev = row_ink_profile(prev, bx0, bx1);
    let prof_curr = row_ink_profile(curr, bx0, bx1);

    for check_len in [90u32, 50u32] {
        let check_len = check_len.min(curr_ext - curr_cut);
        if check_len < 30 {
            continue;
        }
        let mut tex_in_block = 0u32;
        let mut total_in_block = 0u32;
        let mut yy = 0u32;
        while yy < check_len {
            if curr_cut + yy < curr.height() {
                if !is_flat_row(curr, curr_cut + yy, bx0, bx1) {
                    tex_in_block += 1;
                }
                total_in_block += 1;
            }
            yy += 2;
        }
        if total_in_block == 0 || tex_in_block < 3 || (tex_in_block * 4) < total_in_block {
            continue;
        }

        let start_p = curr_cut + 12;
        if start_p + check_len > prev_end {
            continue;
        }
        let mut best_confirmed: Option<(u32, f32)> = None;
        let mut p = start_p;
        while p + check_len <= prev_end {
            let mut diff: u64 = 0;
            let mut ink: u64 = 0;
            for k in 0..check_len {
                let ci = (curr_cut + k) as usize;
                let pi = (p + k) as usize;
                if ci >= prof_curr.len() || pi >= prof_prev.len() {
                    break;
                }
                diff += (prof_curr[ci] as i64 - prof_prev[pi] as i64).unsigned_abs() as u64;
                ink += prof_curr[ci] as u64 + prof_prev[pi] as u64;
            }
            if ink > 0 {
                let rel = (diff as f32 * 2.0) / ink as f32;
                if rel < 0.12 {
                    let s_true = p as i64 - curr_cut as i64;
                    if s_true >= 12 && s_true < measured as i64 {
                        let mut sum_d = 0.0f32;
                        let mut n_d = 0u32;
                        let mut good_d = 0u32;
                        let mut tex_sum_d = 0.0f32;
                        let mut tex_n_d = 0u32;
                        let mut y = 0u32;
                        while y < check_len {
                            let cy = curr_cut + y;
                            let py = p + y;
                            if cy < curr.height() && py < prev.height() {
                                let d = row_max_chunk_diff(prev, py, curr, cy, bx0, bx1);
                                sum_d += d;
                                n_d += 1;
                                if d < 5.0 {
                                    good_d += 1;
                                }
                                if !is_flat_row(curr, cy, bx0, bx1) {
                                    tex_sum_d += d;
                                    tex_n_d += 1;
                                }
                            }
                            y += 2;
                        }
                        if n_d > 0 && tex_n_d > 0 {
                            let mean_d = sum_d / n_d as f32;
                            let tex_mean_d = tex_sum_d / tex_n_d as f32;
                            let good_frac = good_d as f32 / n_d as f32;
                            if mean_d < 3.5 && tex_mean_d < 4.5 && good_frac >= 0.90 {
                                let s_u = s_true as u32;
                                let check_end = prev_end.saturating_sub(s_u);
                                let check_start = header_end.min(check_end / 2);
                                let full_err = if check_end > check_start + 16 {
                                    full_band_diff(
                                        prev,
                                        curr,
                                        check_start,
                                        check_end,
                                        s_true as i32,
                                        bx0,
                                        bx1,
                                    )
                                } else {
                                    mean_d
                                };
                                let (cov, tex_cov) =
                                    verify_overlap_coverage(prev, curr, s_u, check_start, bx0, bx1);
                                if full_err <= 4.0 && cov >= 0.75 && tex_cov >= 0.70 {
                                    let cand = (s_u, full_err);
                                    if best_confirmed.is_none()
                                        || full_err < best_confirmed.unwrap().1
                                    {
                                        best_confirmed = Some(cand);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            p += 1;
        }
        if let Some((s, _)) = best_confirmed {
            return s;
        }
    }
    measured
}

pub fn stitch_slices(
    slices: Vec<DynamicImage>,
    cfg: StitchConfig,
    dir: ScrollDirection,
    diag_opts: Option<&DiagOptions>,
) -> Option<DynamicImage> {
    diag_clear();
    if slices.is_empty() {
        diag_push(&format!("BUILD {} | wycinki=0 (brak danych)", BUILD_ID));
        diag_write_summary(diag_opts, &slices, None);
        return None;
    }
    if slices.len() == 1 {
        diag_push(&format!("BUILD {} | wycinki=1 (tylko jeden wycinek, brak sklejania)", BUILD_ID));
        let dims = (slices[0].width(), slices[0].height());
        diag_write_summary(diag_opts, &slices, Some(dims));
        return Some(slices.into_iter().next().unwrap());
    }

    let grays: Vec<GrayImage> = match dir {
        ScrollDirection::Vertical => slices.iter().map(|s| s.to_luma8()).collect(),
        ScrollDirection::Horizontal => slices.iter().map(|s| transpose_gray(&s.to_luma8())).collect(),
    };

    let slice_extent = |s: &DynamicImage| -> u32 {
        match dir {
            ScrollDirection::Vertical => s.height(),
            ScrollDirection::Horizontal => s.width(),
        }
    };

    let mut segments: Vec<(usize, u32, u32)> = Vec::with_capacity(slices.len());
    segments.push((0, 0, slice_extent(&slices[0])));
    let mut shift_history: Vec<u32> = Vec::new();
    let mut prev_shift: Option<u32> = None;

    diag_push(&format!(
        "BUILD {} | wycinki={} | pierwszy={}x{}",
        BUILD_ID,
        slices.len(),
        slices[0].width(),
        slices[0].height()
    ));

    for i in 1..slices.len() {
        let prev_idx = segments.last().unwrap().0;
        if images_almost_equal(&slices[prev_idx], &slices[i], dir) {
            diag_push(&format!("para {}: STOP wycinki prawie rowne (koniec listy)", i));
            break;
        }

        let prev_gray = &grays[prev_idx];
        let curr_gray = &grays[i];
        let curr_ext = slice_extent(&slices[i]);

        let (bx0, bx1) = match dir {
            ScrollDirection::Vertical => default_vertical_band(prev_gray.width().min(curr_gray.width())),
            ScrollDirection::Horizontal => detect_active_band(prev_gray, curr_gray),
        };

        let prefer = median_u32(&shift_history).or(prev_shift);
        let strict_match = find_shift_band(prev_gray, curr_gray, cfg, bx0, bx1, prefer);
        let used_tolerant = strict_match.is_none();
        let matched = strict_match.or_else(|| {
            find_shift_band_core(prev_gray, curr_gray, cfg, bx0, bx1, prefer, true)
        });

        if let Some(m) = matched {
            let header_end = find_header_end(prev_gray, curr_gray, &m, bx0, bx1);
            let footer_trim = find_footer_trim(prev_gray, curr_gray, &m, bx0, bx1);
            diag_push(&format!(
                "para {}: {} shift={} prefer(mediana)={:?} footer_trim={} header_end={} cands(shift,blad,jakosc)={:?}",
                i,
                if used_tolerant { "ZMIERZONY_TOLERANT" } else { "ZMIERZONY" },
                m.shift,
                prefer,
                footer_trim,
                header_end,
                last_cands_snapshot()
            ));

            let (prev_start, prev_end_raw) = {
                let last = segments.last().unwrap();
                (last.1, last.2)
            };
            let prev_end = prev_end_raw
                .saturating_sub(footer_trim)
                .max(prev_start + 1);
            let corrected = correct_shift_by_new_content(
                prev_gray,
                curr_gray,
                prev_end,
                curr_ext,
                &m,
                header_end,
                bx0,
                bx1,
            );
            if corrected != m.shift {
                diag_push(&format!(
                    "para {}: KOREKTA shift {} -> {} (nowa tresc byla duplikatem)",
                    i, m.shift, corrected
                ));
            }
            shift_history.push(corrected);
            prev_shift = Some(corrected);
            let curr_cut = prev_end.saturating_sub(corrected);

            if curr_cut >= curr_ext {
                continue;
            } else if curr_cut >= header_end {
                let mut snap = 0u32;
                for d in 0..=160 {
                    if curr_cut < header_end + d || prev_end <= prev_start + d {
                        break;
                    }
                    if is_flat_matching_row(prev_gray, prev_end - d, curr_gray, curr_cut - d, bx0, bx1) {
                        snap = d;
                        break;
                    }
                }
                segments.last_mut().unwrap().2 = prev_end - snap;
                segments.push((i, curr_cut - snap, curr_ext));
            } else {
                let mut is_truly_static_header = true;
                let span = header_end - curr_cut;
                if span >= 6 {
                    let mut static_cnt = 0u32;
                    let mut total = 0u32;
                    let step = (span / 32).max(1);
                    let mut y = curr_cut;
                    while y < header_end {
                        if row_max_chunk_diff(prev_gray, y, curr_gray, y, bx0, bx1) < 10.0 {
                            static_cnt += 1;
                        }
                        total += 1;
                        y += step;
                    }
                    if total > 0 && (static_cnt as f32 / total as f32) < 0.65 {
                        is_truly_static_header = false;
                    }
                }
                segments.last_mut().unwrap().2 = prev_end;
                if is_truly_static_header {
                    let start = header_end.min(curr_ext);
                    if start < curr_ext {
                        segments.push((i, start, curr_ext));
                    }
                } else if curr_cut < curr_ext {
                    segments.push((i, curr_cut, curr_ext));
                }
            }
        } else {
            let fb = median_u32(&shift_history).or(prev_shift);
            diag_push(&format!(
                "para {}: FALLBACK shift={:?} prefer(mediana)={:?}",
                i, fb, prefer
            ));
            if let Some(p) = fb {
                let (prev_start, prev_end) = {
                    let last = segments.last().unwrap();
                    (last.1, last.2)
                };
                let curr_cut = prev_end.saturating_sub(p);
                if curr_cut < curr_ext && prev_end > prev_start {
                    segments.last_mut().unwrap().2 = prev_end;
                    segments.push((i, curr_cut, curr_ext));
                }
            } else {
                let sticky = detect_sticky_header_fallback(prev_gray, curr_gray, bx0, bx1).min(curr_ext);
                if sticky > 0 && sticky < curr_ext {
                    segments.push((i, sticky, curr_ext));
                }
            }
        }
    }

    let total_span: u32 = segments.iter().map(|&(_, a, b)| b.saturating_sub(a)).sum();
    if total_span == 0 {
        diag_push("wynik: pusty (total_span=0)");
        diag_write_summary(diag_opts, &slices, None);
        return None;
    }
    diag_push(&format!("wynik: dlugosc={} segmenty={:?}", total_span, segments));

    let out_img = match dir {
        ScrollDirection::Vertical => {
            let max_w = slices.iter().map(|s| s.width()).max().unwrap_or(1);
            let mut out = RgbaImage::new(max_w, total_span);
            let mut y_cursor = 0u32;
            for (idx, start, end) in segments {
                if end <= start {
                    continue;
                }
                let h = end - start;
                let part = slices[idx]
                    .crop_imm(0, start, slices[idx].width(), h)
                    .to_rgba8();
                image::imageops::overlay(&mut out, &part, 0, y_cursor as i64);
                y_cursor += h;
            }
            DynamicImage::ImageRgba8(out)
        }
        ScrollDirection::Horizontal => {
            let max_h = slices.iter().map(|s| s.height()).max().unwrap_or(1);
            let mut out = RgbaImage::new(total_span, max_h);
            let mut x_cursor = 0u32;
            for (idx, start, end) in segments {
                if end <= start {
                    continue;
                }
                let w = end - start;
                let part = slices[idx]
                    .crop_imm(start, 0, w, slices[idx].height())
                    .to_rgba8();
                image::imageops::overlay(&mut out, &part, x_cursor as i64, 0);
                x_cursor += w;
            }
            DynamicImage::ImageRgba8(out)
        }
    };

    diag_write_summary(diag_opts, &slices, Some((out_img.width(), out_img.height())));
    Some(out_img)
}

// ---------------------------------------------------------------------------
// Osobne zasady sklejania dla trybu 14: "Gdy w programie scroll=zoom"
// ---------------------------------------------------------------------------

fn zoom_detect_active_band(prev: &GrayImage, curr: &GrayImage) -> (u32, u32) {
    let w = prev.width().min(curr.width());
    let h = prev.height().min(curr.height());
    let def_x0 = (w * 3) / 100;
    let def_x1 = ((w * 94) / 100).max(def_x0 + 8).min(w);
    if w < 32 || h < 24 {
        return (def_x0, def_x1);
    }
    let y0 = (h * 10) / 100;
    let y1 = ((h * 90) / 100).max(y0 + 1);

    let col_diff = |x: u32| -> f32 {
        let mut sum = 0u64;
        let mut n = 0u64;
        let mut y = y0;
        while y < y1 {
            sum += prev.get_pixel(x, y)[0].abs_diff(curr.get_pixel(x, y)[0]) as u64;
            n += 1;
            y += 3;
        }
        if n == 0 { 0.0 } else { sum as f32 / n as f32 }
    };

    let mut left = None;
    let mut streak = 0u32;
    for x in 0..w {
        if col_diff(x) > 2.0 {
            streak += 1;
            if streak >= 3 {
                left = Some(x.saturating_sub(2));
                break;
            }
        } else {
            streak = 0;
        }
    }
    let Some(l) = left else {
        return (def_x0, def_x1);
    };

    let mut right = w;
    streak = 0;
    for x in (0..w).rev() {
        if col_diff(x) > 2.0 {
            streak += 1;
            if streak >= 3 {
                right = (x + 3).min(w);
                break;
            }
        } else {
            streak = 0;
        }
    }
    if right > l + (w / 5).max(20) {
        (l, right)
    } else {
        (def_x0, def_x1)
    }
}

fn zoom_detect_static_edges(prev: &GrayImage, curr: &GrayImage, bx0: u32, bx1: u32) -> (u32, u32) {
    let h = prev.height().min(curr.height());
    let max_top = (h * 35 / 100).min(h.saturating_sub(40));
    let max_bot = (h * 35 / 100).min(h.saturating_sub(40));

    let mut top_skip = 0u32;
    let mut bad = 0u32;
    for y in 0..max_top {
        if row_max_chunk_diff(prev, y, curr, y, bx0, bx1) < 3.0 {
            top_skip = y + 1;
            bad = 0;
        } else {
            bad += 1;
            if bad >= 4 {
                break;
            }
        }
    }
    if top_skip < 6 || !(0..top_skip).any(|y| !is_flat_row(curr, y, bx0, bx1)) {
        top_skip = 0;
    }

    let mut bot_skip = 0u32;
    bad = 0;
    for off in 1..=max_bot {
        let y = h - off;
        if y <= top_skip + 30 {
            break;
        }
        if row_max_chunk_diff(prev, y, curr, y, bx0, bx1) < 3.0 {
            bot_skip = off;
            bad = 0;
        } else {
            bad += 1;
            if bad >= 4 {
                break;
            }
        }
    }
    if bot_skip < 6 || !(0..bot_skip).any(|off| !is_flat_row(curr, h - 1 - off, bx0, bx1)) {
        bot_skip = 0;
    }
    (top_skip, bot_skip)
}

fn zoom_row_energy(gray: &GrayImage, y: u32, bx0: u32, bx1: u32) -> f32 {
    if y >= gray.height() {
        return 0.0;
    }
    let w = gray.width();
    let x0 = bx0.min(w.saturating_sub(4));
    let x1 = bx1.max(x0 + 4).min(w);
    let mut sum = 0u32;
    let mut n = 0u32;
    let mut prev_v = gray.get_pixel(x0, y)[0];
    let y_dn = (y + 1).min(gray.height() - 1);
    let mut x = x0 + 2;
    while x < x1 {
        let v = gray.get_pixel(x, y)[0];
        let vd = gray.get_pixel(x, y_dn)[0];
        sum += v.abs_diff(prev_v) as u32 + v.abs_diff(vd) as u32;
        prev_v = v;
        n += 1;
        x += 2;
    }
    if n == 0 { 0.0 } else { sum as f32 / n as f32 }
}

struct ZoomMatch {
    shift: u32,
    top_skip: u32,
    bot_skip: u32,
    err: f32,
    good_frac: f32,
    act_good_frac: f32,
}

fn find_zoom_shift(
    prev: &GrayImage,
    curr: &GrayImage,
    bx0: u32,
    bx1: u32,
    prefer_shift: Option<u32>,
) -> Option<ZoomMatch> {
    let h = prev.height().min(curr.height());
    let w = prev.width().min(curr.width());
    if h < 48 || w < 24 {
        return None;
    }

    let (top_skip, bot_skip) = zoom_detect_static_edges(prev, curr, bx0, bx1);
    let avail_h = h.saturating_sub(top_skip + bot_skip);
    if avail_h < 32 {
        return None;
    }

    let c_prev = CoarseImage::from_gray_band(prev, bx0, bx1);
    let c_curr = CoarseImage::from_gray_band(curr, bx0, bx1);

    let mut curr_energy = vec![0.0f32; h as usize];
    for y in top_skip..(h - bot_skip) {
        curr_energy[y as usize] = zoom_row_energy(curr, y, bx0, bx1);
    }

    let min_s = 6usize;
    let max_s = ((avail_h as usize * 88) / 100).max(min_s);
    if min_s > max_s {
        return None;
    }

    let mut coarse_scores: Vec<(usize, f32)> = Vec::with_capacity(max_s - min_s + 1);
    for s in min_s..=max_s {
        let overlap = avail_h as usize - s;
        if overlap < 16 {
            continue;
        }
        let step_y = (overlap / 120).max(1);
        let mut sum = 0.0f32;
        let mut n = 0u32;
        let mut act_sum = 0.0f32;
        let mut act_n = 0u32;
        let mut y = 0usize;
        while y < overlap {
            let cy = top_skip as usize + y;
            let py = cy + s;
            let d = coarse_row_diff(c_curr.row(cy), c_prev.row(py));
            sum += d;
            n += 1;
            if curr_energy[cy] > 1.5 {
                act_sum += d;
                act_n += 1;
            }
            y += step_y;
        }
        if n == 0 {
            continue;
        }
        let mean_d = sum / n as f32;
        let act_d = if act_n >= 4 { act_sum / act_n as f32 } else { mean_d };
        let combined = mean_d * 0.4 + act_d * 0.6;
        if combined <= 16.0 {
            coarse_scores.push((s, combined));
        }
    }

    if coarse_scores.is_empty() {
        return None;
    }

    coarse_scores.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut peaks: Vec<usize> = Vec::with_capacity(14);
    for (s, _) in coarse_scores {
        if peaks.iter().all(|&p| p.abs_diff(s) > 4) {
            peaks.push(s);
            if peaks.len() >= 12 {
                break;
            }
        }
    }
    if let Some(p) = prefer_shift {
        let pu = p as usize;
        if pu >= min_s && pu <= max_s && peaks.iter().all(|&q| q.abs_diff(pu) > 4) {
            peaks.push(pu);
        }
    }

    let mut best: Option<(f32, ZoomMatch)> = None;

    for peak in peaks {
        let mut local_s = 0u32;
        let mut local_err = f32::MAX;
        for delta in -4i32..=4 {
            let s = peak as i32 + delta;
            if s < min_s as i32 || s > max_s as i32 {
                continue;
            }
            let su = s as u32;
            let y_a = top_skip;
            let y_b = h - bot_skip - su;
            if y_b <= y_a + 12 {
                continue;
            }
            let err = full_band_diff(prev, curr, y_a, y_b, s, bx0, bx1);
            if err < local_err {
                local_err = err;
                local_s = su;
            }
        }

        if local_s == 0 || local_err > 11.0 {
            continue;
        }

        let overlap = avail_h.saturating_sub(local_s);
        if overlap < 12 {
            continue;
        }

        let step_y = (overlap / 90).max(1);
        let half = overlap / 2;
        let mut good_all = 0u32;
        let mut tot_all = 0u32;
        let mut act_good = 0u32;
        let mut act_tot = 0u32;
        let mut act_err_sum = 0.0f32;
        let mut h1_good = 0u32;
        let mut h1_tot = 0u32;
        let mut h2_good = 0u32;
        let mut h2_tot = 0u32;
        let mut act_h1_good = 0u32;
        let mut act_h1_tot = 0u32;
        let mut act_h2_good = 0u32;
        let mut act_h2_tot = 0u32;

        let mut off = 0u32;
        while off < overlap {
            let cy = top_skip + off;
            let py = cy + local_s;
            let d = row_max_chunk_diff(prev, py, curr, cy, bx0, bx1);
            let ok = d < 10.0;
            if ok {
                good_all += 1;
            }
            tot_all += 1;
            if off < half {
                if ok { h1_good += 1; }
                h1_tot += 1;
            } else {
                if ok { h2_good += 1; }
                h2_tot += 1;
            }
            if curr_energy[cy as usize] > 1.5 {
                if ok {
                    act_good += 1;
                }
                act_tot += 1;
                act_err_sum += d;
                if off < half {
                    if ok { act_h1_good += 1; }
                    act_h1_tot += 1;
                } else {
                    if ok { act_h2_good += 1; }
                    act_h2_tot += 1;
                }
            }
            off += step_y;
        }

        if tot_all == 0 {
            continue;
        }
        let good_frac = good_all as f32 / tot_all as f32;
        let act_good_frac = if act_tot >= 4 {
            act_good as f32 / act_tot as f32
        } else {
            good_frac
        };
        let act_mad = if act_tot >= 4 {
            act_err_sum / act_tot as f32
        } else {
            local_err
        };

        if good_frac < 0.70 || act_good_frac < 0.62 || act_mad > 13.0 {
            continue;
        }
        if overlap >= 32 && h1_tot >= 4 && h2_tot >= 4 {
            let f1 = h1_good as f32 / h1_tot as f32;
            let f2 = h2_good as f32 / h2_tot as f32;
            if f1 < 0.58 || f2 < 0.58 {
                continue;
            }
        }
        if overlap >= 32 && act_h1_tot >= 4 && act_h2_tot >= 4 {
            let af1 = act_h1_good as f32 / act_h1_tot as f32;
            let af2 = act_h2_good as f32 / act_h2_tot as f32;
            if af1 < 0.62 || af2 < 0.62 {
                continue;
            }
        }

        let mut score =
            (overlap as f32).sqrt() * act_good_frac * good_frac / (1.0 + act_mad * 2.0);
        if let Some(p) = prefer_shift {
            if local_s.abs_diff(p) <= 15 {
                score *= 1.18;
            }
        }

        let replace = match &best {
            None => true,
            Some((bq, _)) => score > *bq,
        };
        if replace {
            best = Some((
                score,
                ZoomMatch {
                    shift: local_s,
                    top_skip,
                    bot_skip,
                    err: local_err,
                    good_frac,
                    act_good_frac,
                },
            ));
        }
    }

    best.map(|(_, m)| m)
}

pub fn stitch_two_is_same_zoom(a: &DynamicImage, b: &DynamicImage, dir: ScrollDirection) -> bool {
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let ga = a.to_luma8();
    let gb = b.to_luma8();
    let w = ga.width();
    let h = ga.height();

    match dir {
        ScrollDirection::Vertical => {
            let x0 = w * 8 / 100;
            let x1 = (w * 92 / 100).max(x0 + 1);
            let mut sum = 0u64;
            let mut n = 0u64;
            let mut changed_rows = 0u32;
            for y in (0..h).step_by(2) {
                let mut r_sum = 0u64;
                let mut r_n = 0u64;
                for x in (x0..x1).step_by(2) {
                    let d = ga.get_pixel(x, y)[0].abs_diff(gb.get_pixel(x, y)[0]) as u64;
                    sum += d;
                    r_sum += d;
                    n += 1;
                    r_n += 1;
                }
                if r_n > 0 && (r_sum as f32 / r_n as f32) > 2.2 {
                    changed_rows += 1;
                }
            }
            n > 0 && (sum as f32 / n as f32) < 0.30 && changed_rows < 2
        }
        ScrollDirection::Horizontal => {
            let y0 = h * 8 / 100;
            let y1 = (h * 92 / 100).max(y0 + 1);
            let mut sum = 0u64;
            let mut n = 0u64;
            let mut changed_cols = 0u32;
            for x in (0..w).step_by(2) {
                let mut c_sum = 0u64;
                let mut c_n = 0u64;
                for y in (y0..y1).step_by(2) {
                    let d = ga.get_pixel(x, y)[0].abs_diff(gb.get_pixel(x, y)[0]) as u64;
                    sum += d;
                    c_sum += d;
                    n += 1;
                    c_n += 1;
                }
                if c_n > 0 && (c_sum as f32 / c_n as f32) > 2.2 {
                    changed_cols += 1;
                }
            }
            n > 0 && (sum as f32 / n as f32) < 0.30 && changed_cols < 2
        }
    }
}

pub fn measure_shift_zoom(prev: &DynamicImage, curr: &DynamicImage, dir: ScrollDirection) -> Option<u32> {
    let (p, c) = match dir {
        ScrollDirection::Vertical => (prev.to_luma8(), curr.to_luma8()),
        ScrollDirection::Horizontal => (
            transpose_gray(&prev.to_luma8()),
            transpose_gray(&curr.to_luma8()),
        ),
    };
    let (bx0, bx1) = zoom_detect_active_band(&p, &c);
    find_zoom_shift(&p, &c, bx0, bx1, None).map(|m| m.shift)
}

pub fn measure_shift_zoom_probe(prev: &DynamicImage, curr: &DynamicImage, dir: ScrollDirection) -> Option<u32> {
    let (p, c) = match dir {
        ScrollDirection::Vertical => (prev.to_luma8(), curr.to_luma8()),
        ScrollDirection::Horizontal => (
            transpose_gray(&prev.to_luma8()),
            transpose_gray(&curr.to_luma8()),
        ),
    };
    let (bx0, bx1) = zoom_detect_active_band(&p, &c);
    find_zoom_shift(&p, &c, bx0, bx1, None)
        .filter(|m| m.err <= 7.5 && m.good_frac >= 0.75 && m.act_good_frac >= 0.70)
        .map(|m| m.shift)
}

pub fn stitch_slices_zoom(
    slices: Vec<DynamicImage>,
    _cfg: StitchConfig,
    dir: ScrollDirection,
    diag_opts: Option<&DiagOptions>,
) -> Option<DynamicImage> {
    diag_clear();
    if slices.is_empty() {
        diag_push(&format!("BUILD {} [SCROLL=ZOOM] | wycinki=0", BUILD_ID));
        diag_write_summary(diag_opts, &slices, None);
        return None;
    }
    if slices.len() == 1 {
        diag_push(&format!("BUILD {} [SCROLL=ZOOM] | wycinki=1", BUILD_ID));
        let dims = (slices[0].width(), slices[0].height());
        diag_write_summary(diag_opts, &slices, Some(dims));
        return Some(slices.into_iter().next().unwrap());
    }

    let grays: Vec<GrayImage> = match dir {
        ScrollDirection::Vertical => slices.iter().map(|s| s.to_luma8()).collect(),
        ScrollDirection::Horizontal => slices.iter().map(|s| transpose_gray(&s.to_luma8())).collect(),
    };

    let slice_extent = |s: &DynamicImage| -> u32 {
        match dir {
            ScrollDirection::Vertical => s.height(),
            ScrollDirection::Horizontal => s.width(),
        }
    };

    let mut segments: Vec<(usize, u32, u32)> = Vec::with_capacity(slices.len());
    segments.push((0, 0, slice_extent(&slices[0])));
    let mut shift_history: Vec<u32> = Vec::new();

    diag_push(&format!(
        "BUILD {} [SCROLL=ZOOM] | wycinki={} | pierwszy={}x{}",
        BUILD_ID,
        slices.len(),
        slices[0].width(),
        slices[0].height()
    ));

    for i in 1..slices.len() {
        let prev_idx = segments.last().unwrap().0;
        if stitch_two_is_same_zoom(&slices[prev_idx], &slices[i], dir) {
            diag_push(&format!("para {}: STOP wycinki rowne", i));
            break;
        }
        let prev_g = &grays[prev_idx];
        let curr_g = &grays[i];
        let curr_ext = slice_extent(&slices[i]);
        let (bx0, bx1) = zoom_detect_active_band(prev_g, curr_g);
        let prefer = median_u32(&shift_history);

        if let Some(m) = find_zoom_shift(prev_g, curr_g, bx0, bx1, prefer) {
            diag_push(&format!(
                "para {}: ZOOM_MATCH shift={} top_skip={} bot_skip={} err={:.2} band=({}, {})",
                i, m.shift, m.top_skip, m.bot_skip, m.err, bx0, bx1
            ));
            shift_history.push(m.shift);

            let (prev_start, prev_end_raw) = {
                let last = segments.last().unwrap();
                (last.1, last.2)
            };
            let prev_end = prev_end_raw
                .saturating_sub(m.bot_skip)
                .max(prev_start + 1);
            let curr_cut = prev_end.saturating_sub(m.shift).max(m.top_skip);

            if curr_cut < curr_ext {
                segments.last_mut().unwrap().2 = prev_end;
                segments.push((i, curr_cut, curr_ext));
            }
        } else if let Some(fb) = prefer {
            diag_push(&format!("para {}: ZOOM_FALLBACK shift={}", i, fb));
            let (prev_start, prev_end) = {
                let last = segments.last().unwrap();
                (last.1, last.2)
            };
            let curr_cut = prev_end.saturating_sub(fb);
            if curr_cut < curr_ext && prev_end > prev_start {
                segments.last_mut().unwrap().2 = prev_end;
                segments.push((i, curr_cut, curr_ext));
            }
        } else {
            diag_push(&format!("para {}: ZOOM_SKIP brak dopasowania", i));
        }
    }

    let total_span: u32 = segments.iter().map(|&(_, a, b)| b.saturating_sub(a)).sum();
    if total_span == 0 {
        diag_push("wynik [SCROLL=ZOOM]: pusty");
        diag_write_summary(diag_opts, &slices, None);
        return None;
    }
    diag_push(&format!("wynik [SCROLL=ZOOM]: dlugosc={} segmenty={:?}", total_span, segments));

    let out_img = match dir {
        ScrollDirection::Vertical => {
            let max_w = slices.iter().map(|s| s.width()).max().unwrap_or(1);
            let mut out = RgbaImage::new(max_w, total_span);
            let mut y_cursor = 0u32;
            for (idx, start, end) in segments {
                if end <= start {
                    continue;
                }
                let h = end - start;
                let part = slices[idx]
                    .crop_imm(0, start, slices[idx].width(), h)
                    .to_rgba8();
                image::imageops::overlay(&mut out, &part, 0, y_cursor as i64);
                y_cursor += h;
            }
            DynamicImage::ImageRgba8(out)
        }
        ScrollDirection::Horizontal => {
            let max_h = slices.iter().map(|s| s.height()).max().unwrap_or(1);
            let mut out = RgbaImage::new(total_span, max_h);
            let mut x_cursor = 0u32;
            for (idx, start, end) in segments {
                if end <= start {
                    continue;
                }
                let w = end - start;
                let part = slices[idx]
                    .crop_imm(start, 0, w, slices[idx].height())
                    .to_rgba8();
                image::imageops::overlay(&mut out, &part, x_cursor as i64, 0);
                x_cursor += w;
            }
            DynamicImage::ImageRgba8(out)
        }
    };

    diag_write_summary(diag_opts, &slices, Some((out_img.width(), out_img.height())));
    Some(out_img)
}

fn images_almost_equal(a: &DynamicImage, b: &DynamicImage, dir: ScrollDirection) -> bool {
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let ga = a.to_luma8();
    let gb = b.to_luma8();
    let w = ga.width();
    let h = ga.height();

    match dir {
        ScrollDirection::Vertical => {
            let mut sum: u64 = 0;
            let mut n: u64 = 0;
            let mut changed_rows = 0u32;
            let x0 = w * 10 / 100;
            let x1 = (w * 90 / 100).max(x0 + 1);
            for y in (0..h).step_by(4) {
                let mut row_sum = 0u64;
                let mut row_n = 0u64;
                for x in (x0..x1).step_by(4) {
                    let d = ga.get_pixel(x, y)[0].abs_diff(gb.get_pixel(x, y)[0]) as u64;
                    sum += d;
                    row_sum += d;
                    n += 1;
                    row_n += 1;
                }
                if row_n > 0 && (row_sum as f32 / row_n as f32) > 2.5 {
                    changed_rows += 1;
                }
            }
            if n == 0 {
                return false;
            }
            (sum as f32 / n as f32) < 0.35 && changed_rows < 3
        }
        ScrollDirection::Horizontal => {
            let mut sum: u64 = 0;
            let mut n: u64 = 0;
            let mut changed_cols = 0u32;
            let y0 = h * 10 / 100;
            let y1 = (h * 90 / 100).max(y0 + 1);
            for x in (0..w).step_by(4) {
                let mut col_sum = 0u64;
                let mut col_n = 0u64;
                for y in (y0..y1).step_by(4) {
                    let d = ga.get_pixel(x, y)[0].abs_diff(gb.get_pixel(x, y)[0]) as u64;
                    sum += d;
                    col_sum += d;
                    n += 1;
                    col_n += 1;
                }
                if col_n > 0 && (col_sum as f32 / col_n as f32) > 2.5 {
                    changed_cols += 1;
                }
            }
            if n == 0 {
                return false;
            }
            (sum as f32 / n as f32) < 0.35 && changed_cols < 3
        }
    }
}

pub fn stitch_two_is_same(a: &DynamicImage, b: &DynamicImage, dir: ScrollDirection) -> bool {
    images_almost_equal(a, b, dir)
}

pub fn cleanup_slice_files() {
    if let Ok(entries) = std::fs::read_dir(".") {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if name.starts_with("slice_") && name.ends_with(".png") {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
}