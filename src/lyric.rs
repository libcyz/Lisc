use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct LyricLine {
    pub time_secs: f64,
    pub text: String,
    pub trans: Option<String>,
}

/// 解析标准 LRC 歌词文本，并在提供译文时按相近时间戳自动合并。
pub fn parse_lrc(raw_lrc: &str, raw_trans: Option<&str>) -> Vec<LyricLine> {
    let mut lines = parse_single_lrc(raw_lrc);
    if lines.is_empty() {
        return lines;
    }

    if let Some(t_raw) = raw_trans {
        let trans_lines = parse_single_lrc(t_raw);
        for line in &mut lines {
            let matched = trans_lines
                .iter()
                .find(|tl| (tl.time_secs - line.time_secs).abs() <= 0.35 && !tl.text.is_empty());
            if let Some(tl) = matched {
                if tl.text != line.text {
                    line.trans = Some(tl.text.clone());
                }
            }
        }
    }

    lines
}

fn parse_single_lrc(raw: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let mut rest = line.trim();
        let mut timestamps = Vec::new();

        // 一行可能包含多个时间标签，例如 [00:12.50][00:30.00]副歌
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close_idx) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..close_idx];
            if let Some(ts) = parse_timestamp(tag) {
                timestamps.push(ts);
                rest = &after_open[close_idx + 1..];
            } else {
                // 非时间元信息标签，整行跳过
                timestamps.clear();
                break;
            }
        }

        let text = rest.trim();
        if text.is_empty() || timestamps.is_empty() {
            continue;
        }
        for ts in timestamps {
            out.push(LyricLine {
                time_secs: ts,
                text: text.to_string(),
                trans: None,
            });
        }
    }

    // 使用 total_cmp 按浮点时间戳稳定排序，避免 NaN 导致 panic
    out.sort_by(|a, b| a.time_secs.total_cmp(&b.time_secs));
    out
}

fn parse_timestamp(tag: &str) -> Option<f64> {
    let (m_str, s_part) = tag.split_once(':')?;
    let mins: f64 = m_str.trim().parse().ok()?;
    let secs: f64 = s_part.trim().replace(':', ".").parse().ok()?;
    if mins >= 0.0 && secs >= 0.0 {
        Some(mins * 60.0 + secs)
    } else {
        None
    }
}

/// 根据当前播放秒数二分查找高亮歌词行索引。
pub fn active_line_index(lines: &[LyricLine], position_secs: f64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    // 提前 0.15 秒切行，人眼观感更跟拍
    let pos = position_secs + 0.15;
    // partition_point 返回首个严格大于 pos 的下标
    let idx = lines.partition_point(|l| l.time_secs <= pos);
    Some(idx.saturating_sub(1))
}

/// 尝试读取本地音频同目录下的同名 .lrc 歌词文件。
pub fn load_local_lrc(audio_path: &Path) -> Option<Vec<LyricLine>> {
    let text = fs::read_to_string(audio_path.with_extension("lrc")).ok()?;
    let parsed = parse_lrc(&text, None);
    if parsed.is_empty() {
        None
    } else {
        Some(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_lrc_and_active_lookup() {
        let raw = "[ti:Test]\n[00:05.00]Line One\n[00:12.50][00:30.00]Chorus\n";
        let trans = "[00:05.00]第一行\n";
        let lines = parse_lrc(raw, Some(trans));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "Line One");
        assert_eq!(lines[0].trans.as_deref(), Some("第一行"));
        assert_eq!(lines[1].text, "Chorus");
        assert_eq!(lines[2].time_secs, 30.0);

        assert_eq!(active_line_index(&lines, 6.0), Some(0));
        assert_eq!(active_line_index(&lines, 13.0), Some(1));
        assert_eq!(active_line_index(&lines, 31.0), Some(2));
    }
}
