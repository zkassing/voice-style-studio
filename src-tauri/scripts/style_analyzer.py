#!/usr/bin/env python3
"""
个人口播语言指纹分析引擎 & Markdown 风格档案生成器。
纯 Python 标准库实现，零外部依赖。
"""
import math
import re
from collections import Counter
from datetime import datetime
from typing import Any, Dict, List

# 常见口语连接词 / 口癖 / 自我校准表达
FILLER_AND_CONNECTORS = [
    "其实", "就是", "然后", "说白了", "你看", "你想啊", "你想", "对吧", "对不对",
    "是不是", "但是", "不过", "所以", "因为", "而且", "反正", "基本上", "大概",
    "可能", "应该", "确实", "真的", "完全", "特别", "非常", "有点", "比较",
    "我觉得", "我认为", "我发现", "我感觉", "老实说", "说实话", "坦白讲",
    "准确说", "换句话说", "举个例子", "打个比方", "比如说", "比如",
    "怎么说呢", "你懂吗", "你知道吗", "核心是", "关键是", "问题是", "重点是",
    "千万不要", "一定要", "根本", "压根", "直接", "干脆", "居然", "竟然",
    "反而", "宁愿", "哪怕", "只要", "一旦", "结果", "后来", "最后",
]

# 句首起手词（反映口语展开方式）
OPENING_PATTERNS = [
    "其实", "但是", "不过", "所以", "然后", "就是", "我觉得", "我发现", "你想",
    "你看", "比如说", "比如", "因为", "而且", "关键是", "问题是", "说实话",
    "老实说", "反正", "结果", "后来", "首先", "第二", "最后", "如果", "哪怕",
]

# 现场自我校准/口语真实感表达
CALIBRATION_PATTERNS = [
    "不对", "准确说", "应该说", "怎么说呢", "我忘了", "好像", "大概", "至少",
    "我一开始", "后来发现", "老实说", "说实话", "坦白讲", "实话实说", "可能",
]

# 常见书面 AI 腔（用于反向监测）
AI_CLICHES = [
    "不可否认", "众所周知", "总而言之", "综上所述", "值得注意的是", "赋能",
    "抓手", "闭环", "底层逻辑", "降维打击", "正向反馈", "核心痛点", "在这个快节奏的时代",
]

PRONOUNS = ["我", "你", "咱们", "我们", "大家", "他们", "别人"]

CHINESE_CHAR_RE = re.compile(r"[\u4e00-\u9fff]")
SENTENCE_SPLIT_RE = re.compile(r"[。！？!?；;\n]+")
CLAUSE_SPLIT_RE = re.compile(r"[，,。！？!?；;、\n]+")
ASCII_WORD_RE = re.compile(r"[A-Za-z][A-Za-z0-9._+-]{1,24}")


def count_zh_chars(text: str) -> int:
    return len(CHINESE_CHAR_RE.findall(text))


def split_clauses(text: str) -> List[str]:
    parts = [p.strip() for p in CLAUSE_SPLIT_RE.split(text) if p.strip()]
    return [p for p in parts if count_zh_chars(p) >= 2]


def split_sentences(text: str) -> List[str]:
    parts = [p.strip() for p in SENTENCE_SPLIT_RE.split(text) if p.strip()]
    return [p for p in parts if count_zh_chars(p) >= 2]


def extract_top_bigrams_trigrams(text: str, limit: int = 20) -> List[Dict[str, Any]]:
    """简单无分词器高频短语提取（用于发现个人专属高频词/概念）。"""
    stop_chars = set("的一是在不了有和人这中大为上个国我以要他时来用们生到作地于出就分对成会可主发年动同工也能下过子说产种面而方后多定行学法所民得经十三之进着等部度家电力里如水化高自二理起小物现实加量都两体制机当使点从业本去把性好应开它合还因由其些然前外天政四日那社义事平形相全表间样与关各重新线内数正心反你明看原又么利比或但质气第向道命此变条只没结解问意建月公无系军很情者最立代想已通并提直题党程展五果料象员革位入常文总次品式活设及管特件长求老头基资边流路级少图山统接知较将组见计别她手角期根论运农指几九区强放决西被干做必战先回则任取据处队南给色光门即保治北造百规热领七海口东导器压志世金增争济阶油思术极交受联什认六共权收证改清己美再采转更单风切打白教速花带安场身车例真务具万每目至达走积示议声报斗完类八离华名确才科张信马节话米整空元况今集温传土许步群广石记需段研界拉林律叫且究观越织装影算低持音众书布复容儿须际商非验连断深难近矿千周委素技备半办青省列习响约支般史感劳便团往酸历市克何除消构府称太准精值号率族维划选标写存候毛亲快效斯院查江型眼王按格养易置派层片始却专状育厂京识适属圆包火住调满县局照参红细引听该铁价严")
    # 提取 2-4 字中文词片段，过滤掉纯虚词组合
    chunks = re.findall(r"[\u4e00-\u9fff]{2,}", text)
    c = Counter()
    for ch in chunks:
        n = len(ch)
        for length in (2, 3):
            for i in range(0, n - length + 1):
                gram = ch[i:i + length]
                # 至少包含一个非超常见虚字
                if all(ch_i in "的了是在我就你他她它这那有和也都不还很把被给到说要去会能看想做" for ch_i in gram):
                    continue
                if gram in FILLER_AND_CONNECTORS:
                    continue
                c[gram] += 1

    # 简单去重：若短词频次与包含它的长词相近，保留更具体的词
    candidates = [(w, cnt) for w, cnt in c.most_common(120) if cnt >= 3]
    selected = []
    for w, cnt in candidates:
        if any(w in prev_w and prev_cnt >= cnt * 0.65 for prev_w, prev_cnt in selected):
            continue
        selected.append((w, cnt))
        if len(selected) >= limit:
            break
    return [{"word": w, "count": cnt} for w, cnt in selected]


def compute_maturity(qualified_sessions: int, total_minutes: float, total_chars: int) -> Dict[str, Any]:
    """根据累计训练量评估风格档案成熟度。"""
    score = min(
        100,
        round(
            min(qualified_sessions, 10) * 4.5
            + min(total_minutes, 120.0) * 0.3
            + min(total_chars, 25000) / 25000 * 19
        ),
    )
    if total_chars < 1500:
        level, label, hint = "L1", "刚起步", "再录 1-2 次 10 分钟以上表达，就能看出你的基础口癖和句长节奏。"
    elif total_chars < 6000:
        level, label, hint = "L2", "初现轮廓", "已捕捉到高频口头禅和基本语速，建议覆盖 3-5 个不同主题并收藏代表金句。"
    elif total_chars < 15000:
        level, label, hint = "L3", "语感成型", "写稿已能明显贴近你的说话习惯，继续补充真实经历与反驳观点会更稳。"
    else:
        level, label, hint = "L4", "高度贴合", "样本量充足，已沉淀出稳定的个人口播指纹，可直接作为所有口播写稿的底层风格母版。"
    return {"score": score, "level": level, "label": label, "hint": hint}


def analyze_sessions(sessions: List[Dict[str, Any]]) -> Dict[str, Any]:
    """聚合分析所有已转写的训练记录。"""
    transcribed = [s for s in sessions if (s.get("transcript") or "").strip()]
    total_sessions = len(sessions)
    transcribed_count = len(transcribed)
    qualified_count = sum(1 for s in sessions if float(s.get("duration_seconds", 0)) >= 600)

    total_duration = sum(float(s.get("duration_seconds", 0)) for s in transcribed)
    total_minutes = round(total_duration / 60.0, 1)

    all_texts = [s.get("transcript", "").strip() for s in transcribed]
    combined = "\n".join(all_texts)
    total_chars = count_zh_chars(combined)

    if not transcribed or total_chars == 0:
        return {
            "summary": {
                "total_sessions": total_sessions,
                "transcribed_sessions": transcribed_count,
                "qualified_10min_sessions": qualified_count,
                "total_minutes": total_minutes,
                "total_chars": 0,
                "avg_cpm": 0,
                "avg_clause_len": 0,
                "short_clause_ratio": 0,
                "question_ratio": 0,
                "maturity": compute_maturity(qualified_count, total_minutes, 0),
            },
            "top_connectors": [],
            "top_openings": [],
            "calibrations": [],
            "pronouns": [],
            "english_terms": [],
            "top_phrases": [],
            "ai_cliches_found": [],
            "clause_distribution": {"short_le8": 0, "mid_9_16": 0, "long_gt16": 0},
            "favorite_quotes": [],
            "auto_samples": [],
            "style_rules_preview": [],
        }

    # 1. 语速（中文字 / 分钟）
    avg_cpm = round(total_chars / max(total_duration / 60.0, 0.1))

    # 2. 句长 & 呼吸节奏
    clauses = split_clauses(combined)
    sentences = split_sentences(combined)
    clause_lens = [count_zh_chars(c) for c in clauses]
    avg_clause_len = round(sum(clause_lens) / max(len(clause_lens), 1), 1)
    short_cnt = sum(1 for l in clause_lens if l <= 8)
    mid_cnt = sum(1 for l in clause_lens if 9 <= l <= 16)
    long_cnt = sum(1 for l in clause_lens if l > 16)
    total_cl = max(len(clause_lens), 1)

    short_clause_ratio = round(short_cnt / total_cl * 100, 1)
    question_cnt = combined.count("？") + combined.count("?")
    question_ratio = round(question_cnt / max(len(sentences), 1) * 100, 1)

    # 3. 高频口癖与连接词（按每千字频次 + 总次数）
    per_k = max(total_chars / 1000.0, 0.2)
    connector_stats = []
    for phrase in FILLER_AND_CONNECTORS:
        cnt = combined.count(phrase)
        if cnt > 0:
            connector_stats.append({
                "word": phrase,
                "count": cnt,
                "per_1k": round(cnt / per_k, 1),
            })
    connector_stats.sort(key=lambda x: (-x["count"], -len(x["word"])))

    # 4. 句首起手词
    opening_counter = Counter()
    for cl in clauses:
        for op in OPENING_PATTERNS:
            if cl.startswith(op):
                opening_counter[op] += 1
                break
    top_openings = [
        {"word": w, "count": cnt, "ratio": round(cnt / total_cl * 100, 1)}
        for w, cnt in opening_counter.most_common(12)
    ]

    # 5. 现场校准表达
    calibrations = []
    for pat in CALIBRATION_PATTERNS:
        cnt = combined.count(pat)
        if cnt > 0:
            calibrations.append({"word": pat, "count": cnt})
    calibrations.sort(key=lambda x: -x["count"])

    # 6. 人称视角分布
    pronoun_counts = []
    p_total = 0
    for p in PRONOUNS:
        cnt = combined.count(p)
        p_total += cnt
        pronoun_counts.append({"word": p, "count": cnt})
    for item in pronoun_counts:
        item["ratio"] = round(item["count"] / max(p_total, 1) * 100, 1)
    pronoun_counts.sort(key=lambda x: -x["count"])

    # 7. 中英混用词汇
    en_counter = Counter(w for w in ASCII_WORD_RE.findall(combined) if len(w) >= 2)
    english_terms = [{"word": w, "count": cnt} for w, cnt in en_counter.most_common(15)]

    # 8. AI 腔自检
    ai_cliches_found = [
        {"word": w, "count": combined.count(w)}
        for w in AI_CLICHES
        if combined.count(w) > 0
    ]

    # 9. 用户手动收藏的金句 + 自动抽取代表原声片段
    favorite_quotes = []
    for s in transcribed:
        for q in s.get("quotes", []):
            txt = (q.get("text") if isinstance(q, dict) else str(q)).strip()
            if txt:
                favorite_quotes.append({
                    "session_id": s.get("id"),
                    "topic": s.get("topic_title", "自由表达"),
                    "text": txt,
                    "note": q.get("note", "") if isinstance(q, dict) else "",
                })

    auto_samples = []
    for s in transcribed[:8]:
        sents = split_sentences(s.get("transcript", ""))
        # 挑长度在 18~75 字之间、带第一人称或口语连接词的典型句子
        picks = []
        for sent in sents:
            zlen = count_zh_chars(sent)
            if 16 <= zlen <= 85 and any(k in sent for k in ("我", "其实", "但是", "说白了", "你看", "我觉得", "？", "?")):
                picks.append(sent)
            if len(picks) >= 2:
                break
        for p in picks:
            auto_samples.append({
                "session_id": s.get("id"),
                "topic": s.get("topic_title", "自由表达"),
                "text": p,
            })

    # 10. 自动提炼可执行的风格规则建议
    rules = []
    if avg_clause_len <= 10:
        rules.append(f"极短句高节奏：平均每气口仅 {avg_clause_len} 字（8字以内短句占 {short_clause_ratio}%），写稿时每句尽量控制在 6-12 字断句，避免长定语。")
    elif avg_clause_len <= 15:
        rules.append(f"自然 conversational 节奏：平均每气口 {avg_clause_len} 字（短句占 {short_clause_ratio}%），适合短句抛判断 + 中句补案例的交替节奏。")
    else:
        rules.append(f"娓娓道来型长气口：平均每气口 {avg_clause_len} 字，写稿时可以允许连贯的因果解释，但每 2-3 句插一个短句收束。")

    if avg_cpm >= 240:
        rules.append(f"快语速高密度（约 {avg_cpm} 字/分钟）：信息推进快，文案不要写过多铺垫和空话。")
    elif avg_cpm >= 170:
        rules.append(f"标准聊天语速（约 {avg_cpm} 字/分钟）：边想边聊的舒适节奏，适合穿插日常停顿和追问。")
    elif avg_cpm > 0:
        rules.append(f"沉稳慢语速（约 {avg_cpm} 字/分钟）：重在笃定感和留白，句子要有停顿感，不要塞太满。")

    top5_conn = [c["word"] for c in connector_stats[:6]]
    if top5_conn:
        rules.append(f"标志性衔接词/口癖：高频使用「{' / '.join(top5_conn)}」，写稿时在转折和递进处优先用这些词替代书面连词（如“然而/此外/因此”）。")

    if question_ratio >= 18:
        rules.append(f"强对话反问感（问句占比 {question_ratio}%）：习惯用反问和自问自答推进观点，写稿时可保留这种把观众拉进对话的感觉。")
    elif question_ratio >= 8:
        rules.append(f"适度互动提问（问句占比 {question_ratio}%）：在切换观点时偶尔抛一个小问题拉回注意力。")

    top_p = pronoun_counts[0]["word"] if pronoun_counts else "我"
    rules.append(f"主视角偏向「{top_p}」：以第一人称真实经历和直接对话为主，少用“很多人/创作者们”这种疏离的第三人称。")

    if calibrations:
        cal_words = "、".join(c["word"] for c in calibrations[:5])
        rules.append(f"自带现场校准感：说话常带「{cal_words}」这类边想边修正的表达，写稿时保留这种克制和真实感，不要写得像标准答案。")

    maturity = compute_maturity(qualified_count, total_minutes, total_chars)

    return {
        "summary": {
            "total_sessions": total_sessions,
            "transcribed_sessions": transcribed_count,
            "qualified_10min_sessions": qualified_count,
            "total_minutes": total_minutes,
            "total_chars": total_chars,
            "avg_cpm": avg_cpm,
            "avg_clause_len": avg_clause_len,
            "short_clause_ratio": short_clause_ratio,
            "question_ratio": question_ratio,
            "maturity": maturity,
        },
        "top_connectors": connector_stats[:18],
        "top_openings": top_openings,
        "calibrations": calibrations[:10],
        "pronouns": pronoun_counts,
        "english_terms": english_terms,
        "top_phrases": extract_top_bigrams_trigrams(combined, limit=18),
        "ai_cliches_found": ai_cliches_found,
        "clause_distribution": {
            "short_le8": round(short_cnt / total_cl * 100, 1),
            "mid_9_16": round(mid_cnt / total_cl * 100, 1),
            "long_gt16": round(long_cnt / total_cl * 100, 1),
        },
        "favorite_quotes": favorite_quotes[:30],
        "auto_samples": auto_samples[:12],
        "style_rules_preview": rules,
    }


def render_style_markdown(analysis: Dict[str, Any], custom_notes: str = "") -> str:
    """将分析结果渲染为可直接放入 `文案规则/我的个人口播风格档案.md` 的规范文档。"""
    s = analysis["summary"]
    m = s["maturity"]
    now = datetime.now().strftime("%Y-%m-%d %H:%M")

    lines = [
        "# 我的个人口播风格档案（由真实录音持续演化）",
        "",
        f"> 最后更新：{now} ｜ 累计有效语料：{s['transcribed_sessions']} 期（达标 10 分钟+：{s['qualified_10min_sessions']} 期）｜ 总时长：{s['total_minutes']} 分钟 ｜ 总字数：{s['total_chars']} 字 ｜ 风格成熟度：**{m['level']} {m['label']}（{m['score']}/100）**",
        ">",
        "> **使用说明（给 AI 写稿时强制遵守）**：本档案全部提炼自本人真实长录音逐字稿。撰写、改写或润色本人口播文案时，优先贴合以下真实语速、气口句长、常用衔接词与原声范例；当通用风格规则与本人的真实说话习惯冲突时，以本档案为准。",
        "",
        "---",
        "",
        "## 一、核心说话指纹（量化基线）",
        "",
        f"- **平均语速**：约 {s['avg_cpm']} 字/分钟",
        f"- **气口句长**：平均每短句 {s['avg_clause_len']} 字（≤8字短句占 {analysis['clause_distribution']['short_le8']}% ｜ 9-16字占 {analysis['clause_distribution']['mid_9_16']}% ｜ >16字长句占 {analysis['clause_distribution']['long_gt16']}%）",
        f"- **提问/反问密度**：{s['question_ratio']}%",
    ]

    if analysis["pronouns"]:
        p_str = " / ".join(f"「{p['word']}」{p['ratio']}%" for p in analysis["pronouns"][:5] if p["count"] > 0)
        lines.append(f"- **人称视角分布**：{p_str}")

    if analysis["english_terms"]:
        en_str = "、".join(e["word"] for e in analysis["english_terms"][:10])
        lines.append(f"- **自然混用的英文/专业词**：{en_str}")

    lines.extend(["", "## 二、写稿必须对齐的个人语感规则", ""])
    for idx, rule in enumerate(analysis["style_rules_preview"], 1):
        lines.append(f"{idx}. {rule}")

    if analysis["top_connectors"]:
        lines.extend(["", "## 三、本人高频口癖与自然衔接词（替代书面连词）", ""])
        lines.append("| 表达 | 出现次数 | 每千字频次 | 写稿用法建议 |")
        lines.append("| :--- | :---: | :---: | :--- |")
        for item in analysis["top_connectors"][:12]:
            tip = "高频签名词，可自然穿插" if item["per_1k"] >= 4 else "适度点缀，保持口语感"
            lines.append(f"| {item['word']} | {item['count']} | {item['per_1k']} | {tip} |")

    if analysis["top_openings"]:
        op_str = "、".join(f"「{o['word']}」({o['count']}次)" for o in analysis["top_openings"][:8])
        lines.extend(["", f"- **习惯起手词**：{op_str}"])

    if analysis["top_phrases"]:
        ph_str = "、".join(p["word"] for p in analysis["top_phrases"][:14])
        lines.append(f"- **个人高频概念词**：{ph_str}")

    if custom_notes.strip():
        lines.extend([
            "",
            "## 四、本人手动补充的风格偏好与红线",
            "",
            custom_notes.strip(),
        ])

    lines.extend(["", "## 五、本人原声金句与语感范本（写稿前先读一遍找感觉）", ""])
    if analysis["favorite_quotes"]:
        lines.append("### 1. 手动标星的「最像我说的话」")
        lines.append("")
        for q in analysis["favorite_quotes"][:15]:
            note_part = f" *（备注：{q['note']}）*" if q.get("note") else ""
            lines.append(f"- 【{q['topic']}】“{q['text']}”{note_part}")
        lines.append("")

    if analysis["auto_samples"]:
        lines.append("### 2. 自动抽取的真实说话片段")
        lines.append("")
        for sm in analysis["auto_samples"][:8]:
            lines.append(f"- 【{sm['topic']}】“{sm['text']}”")
        lines.append("")

    lines.extend([
        "---",
        "*本文件由「口播风格训练台」自动生成与维护，可随时继续录音训练并同步更新。*",
        "",
    ])
    return "\n".join(lines)
