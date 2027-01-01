use crate::db::SessionRecord;
use chrono::Local;
use serde_json::{json, Value};
use std::collections::HashMap;

const FILLER_AND_CONNECTORS: &[&str] = &[
    "其实", "就是", "然后", "说白了", "你看", "你想啊", "你想", "对吧", "对不对",
    "是不是", "但是", "不过", "所以", "因为", "而且", "反正", "基本上", "大概",
    "可能", "应该", "确实", "真的", "完全", "特别", "非常", "有点", "比较",
    "我觉得", "我认为", "我发现", "我感觉", "老实说", "说实话", "坦白讲",
    "准确说", "换句话说", "举个例子", "打个比方", "比如说", "比如",
    "怎么说呢", "你懂吗", "你知道吗", "核心是", "关键是", "问题是", "重点是",
    "千万不要", "一定要", "根本", "压根", "直接", "干脆", "居然", "竟然",
    "反而", "宁愿", "哪怕", "只要", "一旦", "结果", "后来", "最后",
];

const OPENING_PATTERNS: &[&str] = &[
    "其实", "但是", "不过", "所以", "然后", "就是", "我觉得", "我发现", "你想",
    "你看", "比如说", "比如", "因为", "而且", "关键是", "问题是", "说实话",
    "老实说", "反正", "结果", "后来", "首先", "第二", "最后", "如果", "哪怕",
];

const CALIBRATION_PATTERNS: &[&str] = &[
    "不对", "准确说", "应该说", "怎么说呢", "我忘了", "好像", "大概", "至少",
    "我一开始", "后来发现", "老实说", "说实话", "坦白讲", "实话实说", "可能",
];

const AI_CLICHES: &[&str] = &[
    "不可否认", "众所周知", "总而言之", "综上所述", "值得注意的是", "赋能",
    "抓手", "闭环", "底层逻辑", "降维打击", "正向反馈", "核心痛点", "在这个快节奏的时代",
];

const PRONOUNS: &[&str] = &["我", "你", "咱们", "我们", "大家", "他们", "别人"];

const WEAK_ZH_CHARS: &str = "的了是在我就你他她它这那有和也都不还很把被给到说要去会能看想做";

fn is_zh(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

pub fn count_zh_chars(text: &str) -> usize {
    text.chars().filter(|&c| is_zh(c)).count()
}

fn split_by_delims<'a>(text: &'a str, delims: &[char]) -> Vec<&'a str> {
    text.split(|c| delims.contains(&c))
        .map(str::trim)
        .filter(|s| !s.is_empty() && count_zh_chars(s) >= 2)
        .collect()
}

fn extract_ascii_words(text: &str) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+') {
            if cur.is_empty() && !c.is_ascii_alphabetic() {
                continue;
            }
            cur.push(c);
        } else if !cur.is_empty() {
            let trimmed = cur.trim_matches(|ch| matches!(ch, '.' | '-' | '_' | '+'));
            if trimmed.len() >= 2 && trimmed.len() <= 24 {
                *map.entry(trimmed.to_string()).or_insert(0) += 1;
            }
            cur.clear();
        }
    }
    if !cur.is_empty() {
        let trimmed = cur.trim_matches(|ch| matches!(ch, '.' | '-' | '_' | '+'));
        if trimmed.len() >= 2 && trimmed.len() <= 24 {
            *map.entry(trimmed.to_string()).or_insert(0) += 1;
        }
    }
    map
}

fn extract_top_phrases(text: &str, limit: usize) -> Vec<Value> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut run: Vec<char> = Vec::new();

    let mut flush = |chars: &mut Vec<char>| {
        if chars.len() >= 2 {
            for len in [2usize, 3usize] {
                if chars.len() < len {
                    continue;
                }
                for i in 0..=(chars.len() - len) {
                    let slice = &chars[i..i + len];
                    if slice.iter().all(|c| WEAK_ZH_CHARS.contains(*c)) {
                        continue;
                    }
                    let gram: String = slice.iter().collect();
                    if FILLER_AND_CONNECTORS.contains(&gram.as_str()) {
                        continue;
                    }
                    *counts.entry(gram).or_insert(0) += 1;
                }
            }
        }
        chars.clear();
    };

    for c in text.chars() {
        if is_zh(c) {
            run.push(c);
        } else {
            flush(&mut run);
        }
    }
    flush(&mut run);

    let mut cands: Vec<(String, usize)> = counts.into_iter().filter(|(_, c)| *c >= 3).collect();
    cands.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.len().cmp(&a.0.len())));
    cands.truncate(120);

    let mut selected: Vec<(String, usize)> = Vec::new();
    for (w, cnt) in cands {
        if selected
            .iter()
            .any(|(pw, pcnt)| pw.contains(&w) && (*pcnt as f64) >= (cnt as f64) * 0.65)
        {
            continue;
        }
        selected.push((w, cnt));
        if selected.len() >= limit {
            break;
        }
    }
    selected
        .into_iter()
        .map(|(word, count)| json!({ "word": word, "count": count }))
        .collect()
}

fn compute_maturity(qualified_sessions: usize, total_minutes: f64, total_chars: usize) -> Value {
    let raw_score = (qualified_sessions.min(10) as f64) * 4.5
        + total_minutes.min(120.0) * 0.3
        + (total_chars.min(25000) as f64) / 25000.0 * 19.0;
    let score = (raw_score.round() as u32).min(100);
    let (level, label, hint) = if total_chars < 1500 {
        ("L1", "刚起步", "再录 1-2 次 10 分钟以上表达，就能看出你的基础口癖和句长节奏。")
    } else if total_chars < 6000 {
        ("L2", "初现轮廓", "已捕捉到高频口头禅和基本语速，建议覆盖 3-5 个不同主题并收藏代表金句。")
    } else if total_chars < 15000 {
        ("L3", "语感成型", "写稿已能明显贴近你的说话习惯，继续补充真实经历与反驳观点会更稳。")
    } else {
        ("L4", "高度贴合", "样本量充足，已沉淀出稳定的个人口播指纹，可直接作为所有口播写稿的底层风格母版。")
    };
    json!({
        "score": score,
        "level": level,
        "label": label,
        "hint": hint,
    })
}

/// 为单条已转写录音自动生成五维口播表达评分（0-100 分，纯 Rust 离线计算）
pub fn score_session(rec: &SessionRecord, target_minutes: u32) -> Value {
    let text = rec.effective_transcript().trim();
    let char_count = count_zh_chars(text);
    if text.is_empty() || char_count < 15 {
        return json!({
            "available": false,
            "total": 0,
            "grade": "-",
            "grade_label": "待转写评分",
            "cpm": 0,
            "avg_clause_len": 0.0,
            "question_ratio": 0.0,
            "dimensions": [],
            "tips": [],
        });
    }

    let target_sec = (target_minutes.max(1) as f64) * 60.0;
    let dur_sec = rec.duration_seconds.max(1.0);
    let dur_min = dur_sec / 60.0;

    // 1. 时长完成度 (20%)
    let dur_ratio = (dur_sec / target_sec).min(1.0);
    let duration_score = (30.0 + dur_ratio * 70.0).round().clamp(0.0, 100.0) as u32;
    let duration_detail = if dur_sec >= target_sec {
        format!("已达标 {} 分钟目标", target_minutes)
    } else {
        format!("完成度 {:.0}%（目标 {} 分钟）", dur_ratio * 100.0, target_minutes)
    };

    // 2. 语速流畅度 (22%): 中文口播黄金区 175-255 字/分
    let cpm = ((char_count as f64) / dur_min.max(0.15)).round() as u64;
    let fluency_score = if (175..=255).contains(&cpm) {
        96u32
    } else if cpm < 175 {
        let diff = (175 - cpm) as f64;
        (96.0 - diff * 0.45).round().clamp(45.0, 95.0) as u32
    } else {
        let diff = (cpm - 255) as f64;
        (96.0 - diff * 0.35).round().clamp(58.0, 95.0) as u32
    };
    let fluency_detail = if (175..=255).contains(&cpm) {
        format!("{cpm} 字/分 · 黄金聊天语速")
    } else if cpm < 175 {
        format!("{cpm} 字/分 · 略偏沉稳/停顿多")
    } else {
        format!("{cpm} 字/分 · 节奏偏快高密度")
    };

    // 3. 气口节奏感 (20%): 平均短句 9-18 字最自然
    let clauses = split_by_delims(text, &['，', ',', '。', '！', '？', '!', '?', '；', ';', '、', '\n']);
    let sentences = split_by_delims(text, &['。', '！', '？', '!', '?', '；', ';', '\n']);
    let clause_lens: Vec<usize> = clauses.iter().map(|c| count_zh_chars(c)).collect();
    let avg_clause_len = if clause_lens.is_empty() {
        0.0
    } else {
        ((clause_lens.iter().sum::<usize>() as f64 / clause_lens.len() as f64) * 10.0).round() / 10.0
    };
    let short_ratio = if clause_lens.is_empty() {
        0.0
    } else {
        clause_lens.iter().filter(|&&l| l <= 12).count() as f64 / clause_lens.len() as f64
    };
    let mut rhythm_f: f64 = if (9.0..=18.0).contains(&avg_clause_len) {
        92.0
    } else if avg_clause_len < 9.0 {
        (90.0 - (9.0 - avg_clause_len) * 3.5).max(62.0)
    } else {
        (90.0 - (avg_clause_len - 18.0) * 2.8).max(52.0)
    };
    if (0.35..=0.78).contains(&short_ratio) {
        rhythm_f += 6.0;
    }
    let rhythm_score = rhythm_f.round().clamp(45.0, 100.0) as u32;
    let rhythm_detail = format!("平均每气口 {avg_clause_len} 字");

    // 4. 对话与网感 (18%): 问句互动 + 我/你视角 + 口语衔接词
    let q_cnt = text.matches('？').count() + text.matches('?').count();
    let question_ratio = ((q_cnt as f64 / sentences.len().max(1) as f64) * 1000.0).round() / 10.0;
    let per_k = (char_count as f64 / 1000.0).max(0.25);
    let direct_pronouns = text.matches('我').count() + text.matches('你').count() + text.matches("咱们").count();
    let pronoun_rate = direct_pronouns as f64 / per_k;
    let conn_hits: usize = FILLER_AND_CONNECTORS.iter().map(|&w| text.matches(w).count()).sum();
    let conn_rate = conn_hits as f64 / per_k;

    let mut engage_f: f64 = 58.0;
    engage_f += (question_ratio.min(20.0) / 20.0) * 16.0;
    engage_f += (pronoun_rate.min(35.0) / 35.0) * 14.0;
    engage_f += if (8.0..=45.0).contains(&conn_rate) { 12.0 } else { 6.0 };
    let cliche_hits: usize = AI_CLICHES.iter().map(|&w| text.matches(w).count()).sum();
    engage_f -= (cliche_hits as f64) * 6.0;
    let engagement_score = engage_f.round().clamp(40.0, 100.0) as u32;
    let engagement_detail = format!("问句占比 {question_ratio}% · 口语衔接自然");

    // 5. 观点密度与金句 (20%): 逻辑推进词 + 词汇多样性 + 标星金句加分
    let structure_words = ["举个例子", "比如", "但是", "不过", "所以", "因为", "其实", "关键是", "核心是", "问题是", "说白了", "首先", "第二", "最后"];
    let struct_hits: usize = structure_words.iter().map(|&w| text.matches(w).count()).sum();
    let struct_rate = struct_hits as f64 / per_k;

    let mut uniq_chars = std::collections::HashSet::new();
    for c in text.chars() {
        if is_zh(c) {
            uniq_chars.insert(c);
        }
    }
    let richness = (uniq_chars.len() as f64) / (char_count as f64).sqrt().max(1.0);
    let quote_bonus = (rec.quotes.len().min(4) as f64) * 3.5;

    let mut substance_f: f64 = 56.0;
    substance_f += (struct_rate.min(18.0) / 18.0) * 18.0;
    substance_f += ((richness / 14.0).min(1.0)) * 16.0;
    substance_f += quote_bonus;
    let substance_score = substance_f.round().clamp(45.0, 100.0) as u32;
    let substance_detail = if !rec.quotes.is_empty() {
        format!("含 {} 条标星金句 · 逻辑推进清晰", rec.quotes.len())
    } else {
        format!("有效信息 {char_count} 字 · 可标星沉淀金句")
    };

    let total = (
        duration_score as f64 * 0.20
        + fluency_score as f64 * 0.22
        + rhythm_score as f64 * 0.20
        + engagement_score as f64 * 0.18
        + substance_score as f64 * 0.20
    )
    .round()
    .clamp(0.0, 100.0) as u32;

    let (grade, grade_label) = if total >= 90 {
        ("S", "极具个人魅力")
    } else if total >= 80 {
        ("A", "表达扎实流畅")
    } else if total >= 68 {
        ("B", "稳步成长中")
    } else {
        ("C", "建议继续打磨")
    };

    let mut tips: Vec<String> = Vec::new();
    if dur_sec < target_sec * 0.85 {
        tips.push(format!("本次录制时长距 {} 分钟目标还有差距，多讲出 1-2 个真实小故事更能暴露自然语感。", target_minutes));
    }
    if cpm < 165 {
        tips.push(format!("当前语速偏慢（{cpm} 字/分），开场前 30 秒可以更果断地抛出核心观点。"));
    } else if cpm > 275 {
        tips.push(format!("当前语速较快（{cpm} 字/分），在关键金句前后刻意停顿半秒会更有力量。"));
    }
    if avg_clause_len > 20.0 {
        tips.push(format!("平均单气口 {avg_clause_len} 字偏长，试着把长解释拆成两三个短句，呼吸感会更好。"));
    }
    if question_ratio < 6.0 {
        tips.push("可以适度加入 2-3 个反问或「你想想是不是这样」，能立刻拉近和观众的对话感。".to_string());
    }
    if rec.quotes.is_empty() {
        tips.push("听一遍分段逐字稿，给最像你平时说话的 2-3 句点亮「像我」，写稿会更贴合你。".to_string());
    }
    if tips.is_empty() {
        tips.push("整体节奏、流畅度与个人表达感非常稳，保持这个状态继续覆盖新话题！".to_string());
    }
    tips.truncate(2);

    json!({
        "available": true,
        "total": total,
        "grade": grade,
        "grade_label": grade_label,
        "cpm": cpm,
        "avg_clause_len": avg_clause_len,
        "question_ratio": question_ratio,
        "quote_count": rec.quotes.len(),
        "dimensions": [
            { "key": "duration", "label": "时长完成度", "score": duration_score, "detail": duration_detail },
            { "key": "fluency", "label": "语速流畅度", "score": fluency_score, "detail": fluency_detail },
            { "key": "rhythm", "label": "气口节奏感", "score": rhythm_score, "detail": rhythm_detail },
            { "key": "engagement", "label": "对话与网感", "score": engagement_score, "detail": engagement_detail },
            { "key": "substance", "label": "观点与金句", "score": substance_score, "detail": substance_detail },
        ],
        "tips": tips,
    })
}

pub fn analyze_and_render(
    sessions: &[SessionRecord],
    custom_notes: &str,
    ai_profile: &str,
    target_minutes: u32,
) -> (Value, String) {
    let transcribed: Vec<&SessionRecord> = sessions
        .iter()
        .filter(|s| !s.effective_transcript().trim().is_empty())
        .collect();

    // 计算每条已转写录音的评分趋势（按时间从旧到新排列，便于绘制成长曲线）
    let mut trend_items: Vec<Value> = Vec::new();
    let mut score_sum: u64 = 0;
    let mut score_cnt: u64 = 0;
    let mut best_score: u64 = 0;
    let mut self_sum: i64 = 0;
    let mut self_cnt: i64 = 0;
    for s in transcribed.iter().rev() {
        let sc = score_session(s, target_minutes);
        if sc["available"].as_bool().unwrap_or(false) {
            let t = sc["total"].as_u64().unwrap_or(0);
            score_sum += t;
            score_cnt += 1;
            if t > best_score {
                best_score = t;
            }
            if s.self_rating > 0 {
                self_sum += s.self_rating as i64;
                self_cnt += 1;
            }
            let label = s.created_at.get(5..10).unwrap_or(&s.created_at).to_string();
            trend_items.push(json!({
                "id": s.id,
                "label": label,
                "topic": s.topic_title,
                "score": t,
                "grade": sc["grade"],
                "self_rating": s.self_rating,
            }));
        }
    }
    if trend_items.len() > 14 {
        trend_items = trend_items.split_off(trend_items.len() - 14);
    }
    let avg_score = if score_cnt > 0 {
        ((score_sum as f64 / score_cnt as f64) * 10.0).round() / 10.0
    } else {
        0.0
    };
    let avg_self_rating = if self_cnt > 0 {
        ((self_sum as f64 / self_cnt as f64) * 10.0).round() / 10.0
    } else {
        0.0
    };

    let total_sessions = sessions.len();
    let transcribed_count = transcribed.len();
    let qualified_count = sessions
        .iter()
        .filter(|s| s.duration_seconds >= 600.0)
        .count();

    let total_duration: f64 = transcribed.iter().map(|s| s.duration_seconds).sum();
    let total_minutes = (total_duration / 60.0 * 10.0).round() / 10.0;

    let combined = transcribed
        .iter()
        .map(|s| s.effective_transcript().trim())
        .collect::<Vec<_>>()
        .join("\n");
    let total_chars = count_zh_chars(&combined);

    let analysis = if transcribed.is_empty() || total_chars == 0 {
        json!({
            "summary": {
                "total_sessions": total_sessions,
                "transcribed_sessions": transcribed_count,
                "qualified_10min_sessions": qualified_count,
                "total_minutes": total_minutes,
                "total_chars": 0,
                "avg_cpm": 0,
                "avg_clause_len": 0.0,
                "short_clause_ratio": 0.0,
                "question_ratio": 0.0,
                "avg_score": 0.0,
                "best_score": 0,
                "avg_self_rating": 0.0,
                "maturity": compute_maturity(qualified_count, total_minutes, 0),
            },
            "score_trend": [],
            "top_connectors": [],
            "top_openings": [],
            "calibrations": [],
            "pronouns": [],
            "english_terms": [],
            "top_phrases": [],
            "ai_cliches_found": [],
            "clause_distribution": {"short_le8": 0.0, "mid_9_16": 0.0, "long_gt16": 0.0},
            "favorite_quotes": [],
            "auto_samples": [],
            "style_rules_preview": [],
        })
    } else {
        let avg_cpm = ((total_chars as f64) / (total_duration / 60.0).max(0.1)).round() as u64;

        let clauses = split_by_delims(&combined, &['，', ',', '。', '！', '？', '!', '?', '；', ';', '、', '\n']);
        let sentences = split_by_delims(&combined, &['。', '！', '？', '!', '?', '；', ';', '\n']);

        let clause_lens: Vec<usize> = clauses.iter().map(|c| count_zh_chars(c)).collect();
        let total_cl = clause_lens.len().max(1);
        let sum_cl: usize = clause_lens.iter().sum();
        let avg_clause_len = ((sum_cl as f64 / total_cl as f64) * 10.0).round() / 10.0;

        let short_cnt = clause_lens.iter().filter(|&&l| l <= 8).count();
        let mid_cnt = clause_lens.iter().filter(|&&l| (9..=16).contains(&l)).count();
        let long_cnt = clause_lens.iter().filter(|&&l| l > 16).count();

        let short_ratio = ((short_cnt as f64 / total_cl as f64) * 1000.0).round() / 10.0;
        let mid_ratio = ((mid_cnt as f64 / total_cl as f64) * 1000.0).round() / 10.0;
        let long_ratio = ((long_cnt as f64 / total_cl as f64) * 1000.0).round() / 10.0;

        let q_cnt = combined.matches('？').count() + combined.matches('?').count();
        let question_ratio = ((q_cnt as f64 / sentences.len().max(1) as f64) * 1000.0).round() / 10.0;

        let per_k = (total_chars as f64 / 1000.0).max(0.2);
        let mut conn_stats: Vec<(String, usize, f64)> = Vec::new();
        for &p in FILLER_AND_CONNECTORS {
            let cnt = combined.matches(p).count();
            if cnt > 0 {
                let rate = ((cnt as f64 / per_k) * 10.0).round() / 10.0;
                conn_stats.push((p.to_string(), cnt, rate));
            }
        }
        conn_stats.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.len().cmp(&a.0.len())));

        let mut open_map: HashMap<&str, usize> = HashMap::new();
        for cl in &clauses {
            for &op in OPENING_PATTERNS {
                if cl.starts_with(op) {
                    *open_map.entry(op).or_insert(0) += 1;
                    break;
                }
            }
        }
        let mut top_openings: Vec<(&str, usize)> = open_map.into_iter().collect();
        top_openings.sort_by(|a, b| b.1.cmp(&a.1));
        top_openings.truncate(12);

        let mut calibrations: Vec<(&str, usize)> = CALIBRATION_PATTERNS
            .iter()
            .filter_map(|&p| {
                let c = combined.matches(p).count();
                if c > 0 { Some((p, c)) } else { None }
            })
            .collect();
        calibrations.sort_by(|a, b| b.1.cmp(&a.1));

        let mut p_counts: Vec<(&str, usize)> = PRONOUNS
            .iter()
            .map(|&p| (p, combined.matches(p).count()))
            .collect();
        let p_total: usize = p_counts.iter().map(|(_, c)| *c).sum::<usize>().max(1);
        p_counts.sort_by(|a, b| b.1.cmp(&a.1));

        let mut en_vec: Vec<(String, usize)> = extract_ascii_words(&combined).into_iter().collect();
        en_vec.sort_by(|a, b| b.1.cmp(&a.1));
        en_vec.truncate(15);

        let ai_cliches_found: Vec<Value> = AI_CLICHES
            .iter()
            .filter_map(|&w| {
                let c = combined.matches(w).count();
                if c > 0 { Some(json!({"word": w, "count": c})) } else { None }
            })
            .collect();

        let mut favorite_quotes: Vec<Value> = Vec::new();
        for s in &transcribed {
            for q in &s.quotes {
                let t = q.text.trim();
                if !t.is_empty() {
                    favorite_quotes.push(json!({
                        "session_id": s.id,
                        "topic": s.topic_title,
                        "text": t,
                        "note": q.note,
                    }));
                }
            }
        }
        favorite_quotes.truncate(30);

        let mut auto_samples: Vec<Value> = Vec::new();
        for s in transcribed.iter().take(8) {
            let sents = split_by_delims(s.effective_transcript(), &['。', '！', '？', '!', '?', '；', ';', '\n']);
            let mut picked = 0;
            for sent in sents {
                let zlen = count_zh_chars(sent);
                if (16..=85).contains(&zlen)
                    && ["我", "其实", "但是", "说白了", "你看", "我觉得", "？", "?"]
                        .iter()
                        .any(|k| sent.contains(k))
                {
                    auto_samples.push(json!({
                        "session_id": s.id,
                        "topic": s.topic_title,
                        "text": sent,
                    }));
                    picked += 1;
                    if picked >= 2 {
                        break;
                    }
                }
            }
        }
        auto_samples.truncate(12);

        let mut rules: Vec<String> = Vec::new();
        if avg_clause_len <= 10.0 {
            rules.push(format!("极短句高节奏：平均每气口仅 {avg_clause_len} 字（8字以内短句占 {short_ratio}%），写稿时每句尽量控制在 6-12 字断句，避免长定语。"));
        } else if avg_clause_len <= 15.0 {
            rules.push(format!("自然 conversational 节奏：平均每气口 {avg_clause_len} 字（短句占 {short_ratio}%），适合短句抛判断 + 中句补案例的交替节奏。"));
        } else {
            rules.push(format!("娓娓道来型长气口：平均每气口 {avg_clause_len} 字，写稿时允许连贯因果解释，但每 2-3 句插一个短句收束。"));
        }

        if avg_cpm >= 240 {
            rules.push(format!("快语速高密度（约 {avg_cpm} 字/分钟）：信息推进快，文案不要写过多铺垫和空话。"));
        } else if avg_cpm >= 170 {
            rules.push(format!("标准聊天语速（约 {avg_cpm} 字/分钟）：边想边聊的舒适节奏，适合穿插日常停顿和追问。"));
        } else if avg_cpm > 0 {
            rules.push(format!("沉稳慢语速（约 {avg_cpm} 字/分钟）：重在笃定感和留白，句子要有停顿感，不要塞太满。"));
        }

        let top6_conn: Vec<&str> = conn_stats.iter().take(6).map(|(w, _, _)| w.as_str()).collect();
        if !top6_conn.is_empty() {
            rules.push(format!("标志性衔接词/口癖：高频使用「{}」，写稿时在转折和递进处优先用这些词替代书面连词（如“然而/此外/因此”）。", top6_conn.join(" / ")));
        }

        if question_ratio >= 18.0 {
            rules.push(format!("强对话反问感（问句占比 {question_ratio}%）：习惯用反问和自问自答推进观点，写稿时保留把观众拉进对话的感觉。"));
        } else if question_ratio >= 8.0 {
            rules.push(format!("适度互动提问（问句占比 {question_ratio}%）：在切换观点时偶尔抛一个小问题拉回注意力。"));
        }

        let top_p = p_counts.first().map(|(w, _)| *w).unwrap_or("我");
        rules.push(format!("主视角偏向「{top_p}」：以第一人称真实经历和直接对话为主，少用“很多人/创作者们”这种疏离的第三人称。"));

        if !calibrations.is_empty() {
            let cw: Vec<&str> = calibrations.iter().take(5).map(|(w, _)| *w).collect();
            rules.push(format!("自带现场校准感：说话常带「{}」这类边想边修正的表达，写稿时保留这种克制和真实感，不要写得像标准答案。", cw.join("、")));
        }

        json!({
            "summary": {
                "total_sessions": total_sessions,
                "transcribed_sessions": transcribed_count,
                "qualified_10min_sessions": qualified_count,
                "total_minutes": total_minutes,
                "total_chars": total_chars,
                "avg_cpm": avg_cpm,
                "avg_clause_len": avg_clause_len,
                "short_clause_ratio": short_ratio,
                "question_ratio": question_ratio,
                "avg_score": avg_score,
                "best_score": best_score,
                "avg_self_rating": avg_self_rating,
                "maturity": compute_maturity(qualified_count, total_minutes, total_chars),
            },
            "score_trend": trend_items,
            "top_connectors": conn_stats.iter().take(18).map(|(w, c, r)| json!({"word": w, "count": c, "per_1k": r})).collect::<Vec<_>>(),
            "top_openings": top_openings.iter().map(|(w, c)| json!({"word": w, "count": c, "ratio": ((*c as f64 / total_cl as f64) * 1000.0).round() / 10.0})).collect::<Vec<_>>(),
            "calibrations": calibrations.iter().take(10).map(|(w, c)| json!({"word": w, "count": c})).collect::<Vec<_>>(),
            "pronouns": p_counts.iter().map(|(w, c)| json!({"word": w, "count": c, "ratio": ((*c as f64 / p_total as f64) * 1000.0).round() / 10.0})).collect::<Vec<_>>(),
            "english_terms": en_vec.iter().map(|(w, c)| json!({"word": w, "count": c})).collect::<Vec<_>>(),
            "top_phrases": extract_top_phrases(&combined, 18),
            "ai_cliches_found": ai_cliches_found,
            "clause_distribution": {
                "short_le8": short_ratio,
                "mid_9_16": mid_ratio,
                "long_gt16": long_ratio,
            },
            "favorite_quotes": favorite_quotes,
            "auto_samples": auto_samples,
            "style_rules_preview": rules,
        })
    };

    let md = render_markdown(&analysis, custom_notes, ai_profile);
    (analysis, md)
}

fn render_markdown(analysis: &Value, custom_notes: &str, ai_profile: &str) -> String {
    let s = &analysis["summary"];
    let m = &s["maturity"];
    let cd = &analysis["clause_distribution"];
    let now = Local::now().format("%Y-%m-%d %H:%M").to_string();

    let mut lines: Vec<String> = vec![
        "# 我的个人口播风格档案（由真实录音持续演化）".into(),
        "".into(),
        format!(
            "> 最后更新：{now} ｜ 累计有效语料：{} 期（达标 10 分钟+：{} 期）｜ 总时长：{} 分钟 ｜ 总字数：{} 字 ｜ 风格成熟度：**{} {}（{}/100）**",
            s["transcribed_sessions"], s["qualified_10min_sessions"], s["total_minutes"], s["total_chars"],
            m["level"].as_str().unwrap_or("L1"), m["label"].as_str().unwrap_or("刚起步"), m["score"]
        ),
        ">".into(),
        "> **使用说明（给 AI 写稿时强制遵守）**：本档案全部提炼自本人真实长录音逐字稿。撰写、改写或润色本人口播文案时，优先贴合以下真实语速、气口句长、常用衔接词与原声范例；当通用风格规则与本人的真实说话习惯冲突时，以本档案为准。".into(),
        "".into(),
        "---".into(),
        "".into(),
        "## 一、核心说话指纹（量化基线）".into(),
        "".into(),
        format!("- **平均语速**：约 {} 字/分钟", s["avg_cpm"]),
        format!(
            "- **气口句长**：平均每短句 {} 字（≤8字短句占 {}% ｜ 9-16字占 {}% ｜ >16字长句占 {}%）",
            s["avg_clause_len"], cd["short_le8"], cd["mid_9_16"], cd["long_gt16"]
        ),
        format!("- **提问/反问密度**：{}%", s["question_ratio"]),
        format!("- **平均口播评分**：{} 分（最高 {} 分）", s["avg_score"], s["best_score"]),
    ];

    if let Some(arr) = analysis["pronouns"].as_array() {
        let parts: Vec<String> = arr
            .iter()
            .take(5)
            .filter(|p| p["count"].as_u64().unwrap_or(0) > 0)
            .map(|p| format!("「{}」{}%", p["word"].as_str().unwrap_or(""), p["ratio"]))
            .collect();
        if !parts.is_empty() {
            lines.push(format!("- **人称视角分布**：{}", parts.join(" / ")));
        }
    }

    if let Some(arr) = analysis["english_terms"].as_array() {
        let words: Vec<&str> = arr.iter().take(10).filter_map(|e| e["word"].as_str()).collect();
        if !words.is_empty() {
            lines.push(format!("- **自然混用的英文/专业词**：{}", words.join("、")));
        }
    }

    lines.push("".into());
    lines.push("## 二、写稿必须对齐的个人语感规则".into());
    lines.push("".into());
    if let Some(rules) = analysis["style_rules_preview"].as_array() {
        for (i, r) in rules.iter().enumerate() {
            if let Some(txt) = r.as_str() {
                lines.push(format!("{}. {txt}", i + 1));
            }
        }
    }

    if let Some(conns) = analysis["top_connectors"].as_array() {
        if !conns.is_empty() {
            lines.push("".into());
            lines.push("## 三、本人高频口癖与自然衔接词（替代书面连词）".into());
            lines.push("".into());
            lines.push("| 表达 | 出现次数 | 每千字频次 | 写稿用法建议 |".into());
            lines.push("| :--- | :---: | :---: | :--- |".into());
            for item in conns.iter().take(12) {
                let per1k = item["per_1k"].as_f64().unwrap_or(0.0);
                let tip = if per1k >= 4.0 { "高频签名词，可自然穿插" } else { "适度点缀，保持口语感" };
                lines.push(format!(
                    "| {} | {} | {} | {} |",
                    item["word"].as_str().unwrap_or(""),
                    item["count"],
                    per1k,
                    tip
                ));
            }
        }
    }

    if let Some(ops) = analysis["top_openings"].as_array() {
        let parts: Vec<String> = ops
            .iter()
            .take(8)
            .map(|o| format!("「{}」({}次)", o["word"].as_str().unwrap_or(""), o["count"]))
            .collect();
        if !parts.is_empty() {
            lines.push("".into());
            lines.push(format!("- **习惯起手词**：{}", parts.join("、")));
        }
    }

    if let Some(phs) = analysis["top_phrases"].as_array() {
        let words: Vec<&str> = phs.iter().take(14).filter_map(|p| p["word"].as_str()).collect();
        if !words.is_empty() {
            lines.push(format!("- **个人高频概念词**：{}", words.join("、")));
        }
    }

    if !custom_notes.trim().is_empty() {
        lines.push("".into());
        lines.push("## 四、本人手动补充的风格偏好与红线".into());
        lines.push("".into());
        lines.push(custom_notes.trim().to_string());
    }

    lines.push("".into());
    lines.push("## 五、本人原声金句与语感范本（写稿前先读一遍找感觉）".into());
    lines.push("".into());

    if let Some(favs) = analysis["favorite_quotes"].as_array() {
        if !favs.is_empty() {
            lines.push("### 1. 手动标星的「最像我说的话」".into());
            lines.push("".into());
            for q in favs.iter().take(15) {
                let note = q["note"].as_str().unwrap_or("");
                let note_part = if note.is_empty() { String::new() } else { format!(" *（备注：{note}）*") };
                lines.push(format!(
                    "- 【{}】“{}”{}",
                    q["topic"].as_str().unwrap_or("自由表达"),
                    q["text"].as_str().unwrap_or(""),
                    note_part
                ));
            }
            lines.push("".into());
        }
    }

    if let Some(sms) = analysis["auto_samples"].as_array() {
        if !sms.is_empty() {
            lines.push("### 2. 自动抽取的真实说话片段".into());
            lines.push("".into());
            for sm in sms.iter().take(8) {
                lines.push(format!(
                    "- 【{}】“{}”",
                    sm["topic"].as_str().unwrap_or("自由表达"),
                    sm["text"].as_str().unwrap_or("")
                ));
            }
            lines.push("".into());
        }
    }

    if !ai_profile.trim().is_empty() {
        lines.push("## 六、AI 深度提炼的个人口播人格与思维模型".into());
        lines.push("".into());
        lines.push(ai_profile.trim().to_string());
        lines.push("".into());
    }

    lines.push("---".into());
    lines.push("*本文件由「口播练声室」纯 Rust 引擎自动生成与维护，可随时继续录音训练并同步更新。*".into());
    lines.push("".into());

    lines.join("\n")
}
