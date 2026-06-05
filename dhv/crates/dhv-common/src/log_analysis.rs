use std::cmp::min;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

const RESYNC_SEARCH_LIMIT: usize = 200;
const RESYNC_STREAK: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogView {
    Normalized,
    Raw,
}

#[derive(Debug, Clone)]
pub struct ParsedLine {
    pub line_no: usize,
    pub text: String,
    pub masked: String,
    pub family: String,
    pub type_key: String,
    pub vmexit_reason: Option<String>,
    pub branch: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct RunStats {
    pub raw_line_count: usize,
    pub displayed_line_count: usize,
    pub max_branch: Option<u64>,
    pub timed_out: bool,
}

#[derive(Debug, Clone)]
pub struct ParsedLog {
    pub lines: Vec<ParsedLine>,
    pub stats: RunStats,
    pub family_counts: HashMap<String, usize>,
    pub type_counts: HashMap<String, usize>,
    pub vmexit_counts: HashMap<String, usize>,
}

#[derive(Debug, Clone)]
pub struct DivergenceDetail {
    pub line_no: usize,
    pub left: ParsedLine,
    pub right: ParsedLine,
    pub same_masked: bool,
    pub same_family: bool,
    pub same_type: bool,
    pub branch_delta: Option<i64>,
    pub masked_streak: usize,
}

#[derive(Debug, Clone)]
pub struct ResyncPoint {
    pub left_line_no: usize,
    pub right_line_no: usize,
    pub left_match_index: usize,
    pub right_match_index: usize,
    pub left_skipped: usize,
    pub right_skipped: usize,
    pub streak: usize,
}

#[derive(Debug, Clone)]
pub struct PairwiseComparison {
    pub identical: bool,
    pub common_prefix_len: usize,
    pub left_len: usize,
    pub right_len: usize,
    pub divergence: Option<DivergenceDetail>,
    pub exact_resync: Option<ResyncPoint>,
    pub masked_resync: Option<ResyncPoint>,
}

#[derive(Debug, Clone)]
pub struct ShapeComparison {
    pub equivalent: bool,
    pub matched_lines: usize,
    pub mismatch_episodes: usize,
    pub left_skipped: usize,
    pub right_skipped: usize,
    pub first_unresolved_left: Option<usize>,
    pub first_unresolved_right: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeDifferenceKind {
    Exact,
    NumericOnly,
    LocalResync,
    OffsetResync,
    Divergent,
}

#[derive(Debug, Clone)]
pub struct PairShapeSummary {
    pub left_run: u32,
    pub right_run: u32,
    pub kind: ShapeDifferenceKind,
    pub divergence_line: Option<usize>,
    pub branch_delta: Option<i64>,
    pub left_skip: usize,
    pub right_skip: usize,
    pub resync_line_left: Option<usize>,
    pub resync_line_right: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct ShapeGroupSummary {
    pub representative_run: u32,
    pub members: Vec<u32>,
    pub pair_count: usize,
    pub exact_pairs: usize,
    pub numeric_only_pairs: usize,
    pub local_resync_pairs: usize,
    pub offset_resync_pairs: usize,
    pub divergent_pairs: usize,
    pub earliest_non_exact: Option<PairShapeSummary>,
    pub largest_resync: Option<PairShapeSummary>,
}

#[derive(Debug, Clone)]
pub struct CountDelta {
    pub key: String,
    pub left: usize,
    pub right: usize,
    pub delta: isize,
}

pub fn parse_log_file(path: &Path, view: LogView) -> Result<ParsedLog> {
    let text =
        fs::read_to_string(path).with_context(|| format!("reading log file {}", path.display()))?;
    Ok(parse_log_text(&text, view))
}

pub fn parse_log_text(text: &str, view: LogView) -> ParsedLog {
    let mut lines = Vec::new();
    let mut family_counts = HashMap::new();
    let mut type_counts = HashMap::new();
    let mut vmexit_counts = HashMap::new();
    let mut raw_line_count = 0usize;
    let mut max_branch: Option<u64> = None;
    let mut timed_out = false;
    let mut before_progress = true;

    for raw_line in text.lines() {
        raw_line_count += 1;
        if raw_line.contains("TIMEOUT (SIGTERM") {
            timed_out = true;
        }

        if let Some(branch) = line_branch(raw_line) {
            max_branch = Some(max_branch.map_or(branch, |current| current.max(branch)));
            if branch > 0 {
                before_progress = false;
            }
        }

        let Some(display_line) = display_line(raw_line, view) else {
            continue;
        };

        if before_progress && display_line == "VMEXIT reason=DEBUG(21) rip=0x100000" {
            continue;
        }
        if display_line.starts_with("VTIME ") {
            before_progress = false;
        }

        let line_no = lines.len() + 1;
        let classification = classify_line(display_line);
        *family_counts
            .entry(classification.family.clone())
            .or_insert(0) += 1;
        *type_counts
            .entry(classification.type_key.clone())
            .or_insert(0) += 1;
        if let Some(reason) = &classification.vmexit_reason {
            *vmexit_counts.entry(reason.clone()).or_insert(0) += 1;
        }

        lines.push(ParsedLine {
            line_no,
            text: display_line.to_string(),
            masked: mask_numbers(display_line),
            family: classification.family,
            type_key: classification.type_key,
            vmexit_reason: classification.vmexit_reason,
            branch: line_branch(display_line),
        });
    }

    ParsedLog {
        stats: RunStats {
            raw_line_count,
            displayed_line_count: lines.len(),
            max_branch,
            timed_out,
        },
        lines,
        family_counts,
        type_counts,
        vmexit_counts,
    }
}

pub fn compare_logs(left: &ParsedLog, right: &ParsedLog) -> PairwiseComparison {
    let identical = left.lines.len() == right.lines.len()
        && left
            .lines
            .iter()
            .zip(right.lines.iter())
            .all(|(a, b)| a.text == b.text);

    if identical {
        return PairwiseComparison {
            identical: true,
            common_prefix_len: left.lines.len(),
            left_len: left.lines.len(),
            right_len: right.lines.len(),
            divergence: None,
            exact_resync: None,
            masked_resync: None,
        };
    }

    let common_prefix_len = first_difference(&left.lines, &right.lines);
    let left_line = left
        .lines
        .get(common_prefix_len)
        .cloned()
        .unwrap_or_else(|| ParsedLine {
            line_no: common_prefix_len + 1,
            text: "<end of log>".to_string(),
            masked: "<end of log>".to_string(),
            family: "meta".to_string(),
            type_key: "meta:end".to_string(),
            vmexit_reason: None,
            branch: None,
        });
    let right_line = right
        .lines
        .get(common_prefix_len)
        .cloned()
        .unwrap_or_else(|| ParsedLine {
            line_no: common_prefix_len + 1,
            text: "<end of log>".to_string(),
            masked: "<end of log>".to_string(),
            family: "meta".to_string(),
            type_key: "meta:end".to_string(),
            vmexit_reason: None,
            branch: None,
        });

    let divergence = DivergenceDetail {
        line_no: common_prefix_len + 1,
        same_masked: left_line.masked == right_line.masked,
        same_family: left_line.family == right_line.family,
        same_type: left_line.type_key == right_line.type_key,
        branch_delta: branch_delta(left_line.branch, right_line.branch),
        masked_streak: masked_streak(&left.lines, &right.lines, common_prefix_len),
        left: left_line,
        right: right_line,
    };

    PairwiseComparison {
        identical: false,
        common_prefix_len,
        left_len: left.lines.len(),
        right_len: right.lines.len(),
        divergence: Some(divergence),
        exact_resync: find_resync(&left.lines, &right.lines, common_prefix_len, false),
        masked_resync: find_resync(&left.lines, &right.lines, common_prefix_len, true),
    }
}

pub fn compare_shapes(left: &ParsedLog, right: &ParsedLog) -> ShapeComparison {
    let mut left_idx = 0usize;
    let mut right_idx = 0usize;
    let mut matched_lines = 0usize;
    let mut mismatch_episodes = 0usize;
    let mut left_skipped = 0usize;
    let mut right_skipped = 0usize;

    while left_idx < left.lines.len() && right_idx < right.lines.len() {
        if left.lines[left_idx].masked == right.lines[right_idx].masked {
            matched_lines += 1;
            left_idx += 1;
            right_idx += 1;
            continue;
        }

        let Some(resync) = find_resync(&left.lines[left_idx..], &right.lines[right_idx..], 0, true)
        else {
            return ShapeComparison {
                equivalent: false,
                matched_lines,
                mismatch_episodes,
                left_skipped,
                right_skipped,
                first_unresolved_left: left.lines.get(left_idx).map(|line| line.line_no),
                first_unresolved_right: right.lines.get(right_idx).map(|line| line.line_no),
            };
        };

        mismatch_episodes += 1;
        left_skipped += resync.left_match_index;
        right_skipped += resync.right_match_index;
        left_idx += resync.left_match_index;
        right_idx += resync.right_match_index;
    }

    if left_idx != left.lines.len() || right_idx != right.lines.len() {
        mismatch_episodes += 1;
        left_skipped += left.lines.len().saturating_sub(left_idx);
        right_skipped += right.lines.len().saturating_sub(right_idx);
    }

    ShapeComparison {
        equivalent: true,
        matched_lines,
        mismatch_episodes,
        left_skipped,
        right_skipped,
        first_unresolved_left: None,
        first_unresolved_right: None,
    }
}

pub fn summarize_pair_shape(
    left_run: u32,
    right_run: u32,
    left: &ParsedLog,
    right: &ParsedLog,
) -> PairShapeSummary {
    let comparison = compare_logs(left, right);
    if comparison.identical {
        return PairShapeSummary {
            left_run,
            right_run,
            kind: ShapeDifferenceKind::Exact,
            divergence_line: None,
            branch_delta: None,
            left_skip: 0,
            right_skip: 0,
            resync_line_left: None,
            resync_line_right: None,
        };
    }

    let shape = compare_shapes(left, right);
    let divergence = comparison.divergence.as_ref();
    let (left_skip, right_skip, resync_line_left, resync_line_right) = comparison
        .exact_resync
        .as_ref()
        .or(comparison.masked_resync.as_ref())
        .map(|resync| {
            let divergence_line = divergence.map(|detail| detail.line_no).unwrap_or(1);
            let (left_skip, right_skip) = resync_skip_counts(divergence_line, resync);
            (
                left_skip,
                right_skip,
                Some(resync.left_line_no),
                Some(resync.right_line_no),
            )
        })
        .unwrap_or((0, 0, None, None));

    let kind = if !shape.equivalent {
        ShapeDifferenceKind::Divergent
    } else if left_skip != right_skip {
        ShapeDifferenceKind::OffsetResync
    } else if left_skip > 0 || right_skip > 0 {
        ShapeDifferenceKind::LocalResync
    } else {
        ShapeDifferenceKind::NumericOnly
    };

    PairShapeSummary {
        left_run,
        right_run,
        kind,
        divergence_line: divergence.map(|detail| detail.line_no),
        branch_delta: divergence.and_then(|detail| detail.branch_delta),
        left_skip,
        right_skip,
        resync_line_left,
        resync_line_right,
    }
}

pub fn summarize_shape_group(group: &[u32], logs: &[ParsedLog]) -> ShapeGroupSummary {
    let mut exact_pairs = 0usize;
    let mut numeric_only_pairs = 0usize;
    let mut local_resync_pairs = 0usize;
    let mut offset_resync_pairs = 0usize;
    let mut divergent_pairs = 0usize;
    let mut earliest_non_exact: Option<PairShapeSummary> = None;
    let mut largest_resync: Option<PairShapeSummary> = None;
    let mut pair_count = 0usize;

    for (left_pos, left_run) in group.iter().enumerate() {
        for right_run in group.iter().skip(left_pos + 1) {
            pair_count += 1;
            let summary = summarize_pair_shape(
                *left_run,
                *right_run,
                &logs[*left_run as usize - 1],
                &logs[*right_run as usize - 1],
            );

            match summary.kind {
                ShapeDifferenceKind::Exact => exact_pairs += 1,
                ShapeDifferenceKind::NumericOnly => numeric_only_pairs += 1,
                ShapeDifferenceKind::LocalResync => local_resync_pairs += 1,
                ShapeDifferenceKind::OffsetResync => offset_resync_pairs += 1,
                ShapeDifferenceKind::Divergent => divergent_pairs += 1,
            }

            if summary.kind != ShapeDifferenceKind::Exact {
                let replace_earliest = earliest_non_exact
                    .as_ref()
                    .map(|current| {
                        summary.divergence_line.unwrap_or(usize::MAX)
                            < current.divergence_line.unwrap_or(usize::MAX)
                    })
                    .unwrap_or(true);
                if replace_earliest {
                    earliest_non_exact = Some(summary.clone());
                }
            }

            if matches!(
                summary.kind,
                ShapeDifferenceKind::LocalResync | ShapeDifferenceKind::OffsetResync
            ) {
                let replace_largest = largest_resync
                    .as_ref()
                    .map(|current| {
                        let current_size = current.left_skip.max(current.right_skip);
                        let summary_size = summary.left_skip.max(summary.right_skip);
                        summary_size > current_size
                    })
                    .unwrap_or(true);
                if replace_largest {
                    largest_resync = Some(summary.clone());
                }
            }
        }
    }

    ShapeGroupSummary {
        representative_run: group[0],
        members: group.to_vec(),
        pair_count,
        exact_pairs,
        numeric_only_pairs,
        local_resync_pairs,
        offset_resync_pairs,
        divergent_pairs,
        earliest_non_exact,
        largest_resync,
    }
}

pub fn sorted_counts(counts: &HashMap<String, usize>) -> Vec<(String, usize)> {
    let mut items: Vec<_> = counts
        .iter()
        .map(|(key, value)| (key.clone(), *value))
        .collect();
    items.sort_by(|(left_key, left_value), (right_key, right_value)| {
        right_value
            .cmp(left_value)
            .then_with(|| left_key.cmp(right_key))
    });
    items
}

pub fn diff_counts(
    left: &HashMap<String, usize>,
    right: &HashMap<String, usize>,
) -> Vec<CountDelta> {
    let mut merged = HashMap::new();
    for (key, value) in left {
        merged.insert(key.clone(), (*value, 0usize));
    }
    for (key, value) in right {
        merged
            .entry(key.clone())
            .and_modify(|entry| entry.1 = *value)
            .or_insert((0usize, *value));
    }

    let mut deltas: Vec<_> = merged
        .into_iter()
        .filter_map(|(key, (left_value, right_value))| {
            if left_value == right_value {
                return None;
            }
            Some(CountDelta {
                key,
                left: left_value,
                right: right_value,
                delta: right_value as isize - left_value as isize,
            })
        })
        .collect();

    deltas.sort_by(|left, right| {
        right
            .delta
            .abs()
            .cmp(&left.delta.abs())
            .then_with(|| left.key.cmp(&right.key))
    });
    deltas
}

pub fn is_test_id(value: &str) -> bool {
    value.len() == 8 && value.chars().all(|ch| ch.is_ascii_alphanumeric())
}

fn display_line<'a>(raw_line: &'a str, view: LogView) -> Option<&'a str> {
    match view {
        LogView::Raw => Some(raw_line),
        LogView::Normalized => {
            if raw_line.contains("[non_det]") {
                return None;
            }
            let line = strip_det_counter(raw_line);
            if line.starts_with("[klog") && line.contains("] EPT_FAULT ") {
                return None;
            }
            Some(line)
        }
    }
}

fn strip_det_counter(line: &str) -> &str {
    if !line.starts_with("[det_counter=") {
        return line;
    }
    if let Some(close) = line.find(']') {
        let rest = &line[close + 1..];
        return rest.strip_prefix(' ').unwrap_or(rest);
    }
    line
}

fn strip_non_det(line: &str) -> &str {
    if !line.starts_with("[non_det]") {
        return line;
    }
    let rest = &line["[non_det]".len()..];
    rest.strip_prefix(' ').unwrap_or(rest)
}

fn line_branch(line: &str) -> Option<u64> {
    parse_number_after(line, "branch_count=").or_else(|| parse_number_after(line, "branch="))
}

fn parse_number_after(line: &str, needle: &str) -> Option<u64> {
    let pos = line.find(needle)?;
    let rest = &line[pos + needle.len()..];
    let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

fn parse_vmexit_reason(line: &str) -> Option<String> {
    let pos = line.find("reason=")?;
    let rest = &line[pos + "reason=".len()..];
    let mut out = String::new();
    for ch in rest.chars() {
        if ch == '(' || ch.is_whitespace() {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() { None } else { Some(out) }
}

struct Classification {
    family: String,
    type_key: String,
    vmexit_reason: Option<String>,
}

fn classify_line(line: &str) -> Classification {
    let line = strip_non_det(strip_det_counter(line));
    if let Some(payload) = line.strip_prefix("[klog") {
        let message = payload
            .split_once("] ")
            .map(|(_, rest)| rest)
            .unwrap_or(payload)
            .trim();
        if message.starts_with("VMEXIT reason=") {
            let reason = parse_vmexit_reason(message);
            return Classification {
                family: "vmexit".to_string(),
                type_key: format!("vmexit:{}", reason.as_deref().unwrap_or("unknown")),
                vmexit_reason: reason,
            };
        }
        let event = message
            .split_whitespace()
            .next()
            .unwrap_or("klog")
            .trim_end_matches(':')
            .to_ascii_lowercase();
        return Classification {
            family: "klog".to_string(),
            type_key: format!("klog:{}", event),
            vmexit_reason: None,
        };
    }

    if line.starts_with("VMEXIT reason=") {
        let reason = parse_vmexit_reason(line);
        return Classification {
            family: "vmexit".to_string(),
            type_key: format!("vmexit:{}", reason.as_deref().unwrap_or("unknown")),
            vmexit_reason: reason,
        };
    }

    if let Some(kind) = line.strip_prefix("det_uart:") {
        let channel = kind
            .split_whitespace()
            .next()
            .unwrap_or("uart")
            .to_ascii_lowercase();
        return Classification {
            family: "det_uart".to_string(),
            type_key: format!("det_uart:{}", channel),
            vmexit_reason: None,
        };
    }

    let token = line
        .split_whitespace()
        .next()
        .unwrap_or("other")
        .trim_end_matches(':')
        .to_ascii_lowercase();
    Classification {
        family: token.clone(),
        type_key: token,
        vmexit_reason: None,
    }
}

fn mask_numbers(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut idx = 0usize;

    while idx < bytes.len() {
        if bytes[idx] == b'0' && idx + 2 < bytes.len() && bytes[idx + 1] == b'x' {
            let mut j = idx + 2;
            if j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                out.push_str("0x#");
                while j < bytes.len() && bytes[j].is_ascii_hexdigit() {
                    j += 1;
                }
                idx = j;
                continue;
            }
        }

        if bytes[idx].is_ascii_digit() {
            out.push('#');
            idx += 1;
            while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                idx += 1;
            }
            continue;
        }

        out.push(bytes[idx] as char);
        idx += 1;
    }

    out
}

fn first_difference(left: &[ParsedLine], right: &[ParsedLine]) -> usize {
    left.iter()
        .zip(right.iter())
        .position(|(a, b)| a.text != b.text)
        .unwrap_or_else(|| min(left.len(), right.len()))
}

fn masked_streak(left: &[ParsedLine], right: &[ParsedLine], start: usize) -> usize {
    let mut streak = 0usize;
    let mut idx = start;
    while idx < left.len() && idx < right.len() {
        if left[idx].masked != right[idx].masked {
            break;
        }
        streak += 1;
        idx += 1;
    }
    streak
}

fn branch_delta(left: Option<u64>, right: Option<u64>) -> Option<i64> {
    Some(left? as i64 - right? as i64)
}

pub fn resync_skip_counts(divergence_line: usize, resync: &ResyncPoint) -> (usize, usize) {
    (
        resync
            .left_match_index
            .saturating_sub(divergence_line.saturating_sub(1)),
        resync
            .right_match_index
            .saturating_sub(divergence_line.saturating_sub(1)),
    )
}

fn find_resync(
    left: &[ParsedLine],
    right: &[ParsedLine],
    start: usize,
    masked: bool,
) -> Option<ResyncPoint> {
    for skip_total in 1..=(RESYNC_SEARCH_LIMIT * 2) {
        let max_left_skip = skip_total.min(RESYNC_SEARCH_LIMIT);
        for left_skipped in 0..=max_left_skip {
            let right_skipped = skip_total - left_skipped;
            if right_skipped > RESYNC_SEARCH_LIMIT {
                continue;
            }

            let left_idx = start + left_skipped;
            let right_idx = start + right_skipped;
            if left_idx >= left.len() || right_idx >= right.len() {
                continue;
            }

            let streak = streak_from(left, right, left_idx, right_idx, masked);
            if streak >= RESYNC_STREAK {
                return Some(ResyncPoint {
                    left_line_no: left_idx + 1,
                    right_line_no: right_idx + 1,
                    left_match_index: left_idx,
                    right_match_index: right_idx,
                    left_skipped,
                    right_skipped,
                    streak,
                });
            }
        }
    }
    None
}

fn streak_from(
    left: &[ParsedLine],
    right: &[ParsedLine],
    left_idx: usize,
    right_idx: usize,
    masked: bool,
) -> usize {
    let mut streak = 0usize;
    let mut a = left_idx;
    let mut b = right_idx;
    while a < left.len() && b < right.len() {
        let matches = if masked {
            left[a].masked == right[b].masked
        } else {
            left[a].text == right[b].text
        };
        if !matches {
            break;
        }
        streak += 1;
        a += 1;
        b += 1;
    }
    streak
}

#[cfg(test)]
mod tests {
    use super::{LogView, compare_logs, compare_shapes, is_test_id, parse_log_text};

    #[test]
    fn normalized_view_drops_non_det_and_det_counter() {
        let log = concat!(
            "[det_counter=1] foo\n",
            "[non_det] bar\n",
            "[det_counter=2] [klog vcpu=0 branch=42] PIC_IRQ irq=0 state=0\n",
        );
        let parsed = parse_log_text(log, LogView::Normalized);
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].text, "foo");
        assert_eq!(
            parsed.lines[1].text,
            "[klog vcpu=0 branch=42] PIC_IRQ irq=0 state=0"
        );
        assert_eq!(parsed.stats.max_branch, Some(42));
    }

    #[test]
    fn max_branch_ignores_trailing_zero_branches() {
        let log = concat!(
            "[det_counter=1] [klog vcpu=0 branch=100] EPT_FAULT gpa=0x1000\n",
            "[det_counter=2] [klog vcpu=65535 branch=0] PIC_IRQ irq=0 state=1\n",
        );
        let parsed = parse_log_text(log, LogView::Normalized);
        assert_eq!(parsed.stats.max_branch, Some(100));
    }

    #[test]
    fn compare_tracks_numeric_only_divergence() {
        let left = parse_log_text(
            concat!(
                "[det_counter=1] [klog vcpu=0 branch=10] PIC_IRQ irq=0 state=0\n",
                "[det_counter=2] [klog vcpu=0 branch=11] PIC_IRQ irq=0 state=1\n",
            ),
            LogView::Normalized,
        );
        let right = parse_log_text(
            concat!(
                "[det_counter=1] [klog vcpu=0 branch=10] PIC_IRQ irq=0 state=0\n",
                "[det_counter=2] [klog vcpu=0 branch=14] PIC_IRQ irq=0 state=1\n",
            ),
            LogView::Normalized,
        );
        let comparison = compare_logs(&left, &right);
        let divergence = comparison.divergence.expect("divergence");
        assert_eq!(comparison.common_prefix_len, 1);
        assert!(divergence.same_masked);
        assert_eq!(divergence.branch_delta, Some(-3));
    }

    #[test]
    fn compare_finds_resync_after_offset() {
        let left = parse_log_text(
            concat!(
                "[det_counter=1] alpha\n",
                "[det_counter=2] beta\n",
                "[det_counter=3] gamma\n",
                "[det_counter=4] delta\n",
                "[det_counter=5] epsilon\n",
                "[det_counter=6] zeta\n",
                "[det_counter=7] eta\n",
                "[det_counter=8] theta\n",
                "[det_counter=9] iota\n",
                "[det_counter=10] kappa\n",
                "[det_counter=11] lambda\n",
                "[det_counter=12] mu\n",
                "[det_counter=13] nu\n",
            ),
            LogView::Normalized,
        );
        let right = parse_log_text(
            concat!(
                "[det_counter=1] alpha\n",
                "[det_counter=2] inserted\n",
                "[det_counter=3] beta\n",
                "[det_counter=4] gamma\n",
                "[det_counter=5] delta\n",
                "[det_counter=6] epsilon\n",
                "[det_counter=7] zeta\n",
                "[det_counter=8] eta\n",
                "[det_counter=9] theta\n",
                "[det_counter=10] iota\n",
                "[det_counter=11] kappa\n",
                "[det_counter=12] lambda\n",
                "[det_counter=13] mu\n",
                "[det_counter=14] nu\n",
            ),
            LogView::Normalized,
        );
        let comparison = compare_logs(&left, &right);
        let resync = comparison.exact_resync.expect("exact resync");
        assert_eq!(comparison.common_prefix_len, 1);
        assert_eq!(resync.left_skipped, 0);
        assert_eq!(resync.right_skipped, 1);
        assert_eq!(resync.left_line_no, 2);
        assert_eq!(resync.right_line_no, 3);
        assert_eq!(resync.left_match_index, 1);
        assert_eq!(resync.right_match_index, 2);
    }

    #[test]
    fn compare_shapes_accepts_numeric_drift_and_offsets() {
        let left = parse_log_text(
            concat!(
                "[det_counter=1] alpha 1\n",
                "[det_counter=2] beta 10\n",
                "[det_counter=3] gamma 11\n",
                "[det_counter=4] delta 12\n",
                "[det_counter=5] epsilon 13\n",
                "[det_counter=6] zeta 14\n",
                "[det_counter=7] eta 15\n",
                "[det_counter=8] theta 16\n",
                "[det_counter=9] iota 17\n",
                "[det_counter=10] kappa 18\n",
                "[det_counter=11] lambda 19\n",
                "[det_counter=12] mu 20\n",
                "[det_counter=13] nu 21\n",
            ),
            LogView::Normalized,
        );
        let right = parse_log_text(
            concat!(
                "[det_counter=1] alpha 9\n",
                "[det_counter=2] inserted 200\n",
                "[det_counter=3] beta 99\n",
                "[det_counter=4] gamma 98\n",
                "[det_counter=5] delta 97\n",
                "[det_counter=6] epsilon 96\n",
                "[det_counter=7] zeta 95\n",
                "[det_counter=8] eta 94\n",
                "[det_counter=9] theta 93\n",
                "[det_counter=10] iota 92\n",
                "[det_counter=11] kappa 91\n",
                "[det_counter=12] lambda 90\n",
                "[det_counter=13] mu 89\n",
                "[det_counter=14] nu 88\n",
            ),
            LogView::Normalized,
        );
        let shape = compare_shapes(&left, &right);
        assert!(shape.equivalent);
        assert_eq!(shape.mismatch_episodes, 1);
        assert_eq!(shape.right_skipped, 1);
    }

    #[test]
    fn compare_shapes_rejects_real_shape_changes() {
        let left = parse_log_text(
            concat!(
                "[det_counter=1] [klog vcpu=0 branch=10] PIC_IRQ irq=0 state=0\n",
                "[det_counter=2] det_uart: TX \"hello\"\n",
                "[det_counter=3] [klog vcpu=0 branch=11] PIC_IRQ irq=0 state=1\n",
            ),
            LogView::Normalized,
        );
        let right = parse_log_text(
            concat!(
                "[det_counter=1] [klog vcpu=0 branch=10] PIC_IRQ irq=0 state=0\n",
                "[det_counter=2] VMEXIT reason=INOUT rip=0x100\n",
                "[det_counter=3] [klog vcpu=0 branch=11] PIC_IRQ irq=0 state=1\n",
            ),
            LogView::Normalized,
        );
        let shape = compare_shapes(&left, &right);
        assert!(!shape.equivalent);
        assert_eq!(shape.first_unresolved_left, Some(2));
        assert_eq!(shape.first_unresolved_right, Some(2));
    }

    #[test]
    fn test_id_validator_accepts_alnum_only() {
        assert!(is_test_id("45cfbde4"));
        assert!(is_test_id("A1B2C3D4"));
        assert!(!is_test_id("too-long-1"));
        assert!(!is_test_id("bad-id!"));
    }

    #[test]
    fn raw_view_classifies_det_counter_lines_by_content() {
        let log = parse_log_text(
            concat!(
                "[det_counter=100] VMEXIT reason=INOUT(30) rip=0x100\n",
                "[det_counter=101] VTIME 1000 -> 2000 (+1000 branches)\n",
                "[det_counter=102] RDTSCP -> 0xdeadbeef\n",
                "[det_counter=103] det_uart: TX \"hello\"\n",
                "[det_counter=104] VMEXIT reason=RDTSC(27) rip=0x200\n",
            ),
            LogView::Raw,
        );
        assert_eq!(log.lines.len(), 5);
        assert_eq!(log.family_counts.get("vmexit"), Some(&2));
        assert_eq!(log.type_counts.get("vmexit:INOUT"), Some(&1));
        assert_eq!(log.type_counts.get("vmexit:RDTSC"), Some(&1));
        assert_eq!(log.family_counts.get("vtime"), Some(&1));
        assert_eq!(log.family_counts.get("rdtscp"), Some(&1));
        assert_eq!(log.family_counts.get("det_uart"), Some(&1));
        assert!(
            log.family_counts.get("[det_counter=100]").is_none(),
            "det_counter prefix should not leak into family counts"
        );
    }

    #[test]
    fn raw_view_classifies_non_det_klog_lines_correctly() {
        let log = parse_log_text(
            concat!(
                "[non_det] [klog vcpu=0 branch=42] RDTSC_EMU vtsc=0x0 rip=0x0 delta=1 flags=0\n",
                "[non_det] [klog vcpu=0 branch=42] VMEXIT reason=INOUT(30) rip=0x100\n",
                "[non_det] [klog vcpu=0 branch=42] VMENTRY rip=0x100\n",
            ),
            LogView::Raw,
        );
        assert_eq!(log.lines.len(), 3);
        assert_eq!(log.family_counts.get("klog"), Some(&2));
        assert_eq!(log.family_counts.get("vmexit"), Some(&1));
        assert_eq!(log.type_counts.get("klog:rdtsc_emu"), Some(&1));
        assert_eq!(log.type_counts.get("vmexit:INOUT"), Some(&1));
        assert_eq!(log.type_counts.get("klog:vmentry"), Some(&1));
        assert!(
            log.family_counts.get("[non_det]").is_none(),
            "non_det prefix should not leak into family counts"
        );
    }

    #[test]
    fn raw_view_aggregates_mixed_prefix_lines() {
        let log = parse_log_text(
            concat!(
                "[det_counter=1] VMEXIT reason=INOUT(30) rip=0x100\n",
                "[non_det] [klog vcpu=0 branch=0] IO80 val=0 rip=0x0 meta=0x10\n",
                "[det_counter=2] VMEXIT reason=INOUT(30) rip=0x100\n",
                "[non_det] [klog vcpu=0 branch=0] IO80 val=1 rip=0x0 meta=0x10\n",
            ),
            LogView::Raw,
        );
        assert_eq!(log.lines.len(), 4);
        assert_eq!(log.family_counts.get("vmexit"), Some(&2));
        assert_eq!(log.family_counts.get("klog"), Some(&2));
        assert_eq!(log.type_counts.get("vmexit:INOUT"), Some(&2));
        assert_eq!(log.type_counts.get("klog:io80"), Some(&2));
    }
}
