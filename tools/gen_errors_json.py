#!/usr/bin/env python3
"""以源码调用点为准，生成多语言错误码配置文件。

输出结构（支持同一 code 多条不同语境的模板）：
  - axc/loc/zh.json : { "E1003": { "原始字符串未闭合...": "原始字符串未闭合..." }, ... }
  - axc/loc/en.json : { "E1003": { "原始字符串未闭合...": "raw string not closed..." }, ... }
  - axc/loc/messages.json : { "E1003": { "raw_string_not_closed": { "zh": "...", "en": "..." } }, ... }
      (统一多语言文件，diag_msg.rs 运行时读取此文件)
  - rust/src/default_errors.json : {"zh": {...}, "en": {...}}  (diag_msg.rs 内嵌 fallback)

tr(En, code, zh, args) 时，先在 messages.json[code][msg_id]["en"] 以 zh 作 key 查英文翻译；
找不到则回退 zh 中文模板。tr(Zh, ...) 优先从 messages.json 取 zh 字段，找不到回退传入的 zh。

补全规则：源码调用点中出现但尚未收录的 (code, zh) 会被补入，
其 en 先用 zh 做中文占位（中文占位，待后续补英文）。

msg_id 生成规则：
  - 优先从英文翻译提取前 3 个有意义英文单词，小写、下划线连接（如 raw_string_not_closed）；
  - 若英文为中文占位（en == zh）或无法提取，回退为 {code}_{seq:02d}（如 E1003_01）。

用法：python tools/gen_errors_json.py
"""
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DIAG_MSG = os.path.join(ROOT, "rust", "src", "diag_msg.rs")
OUT_DIR = os.path.join(ROOT, "axc", "loc")
ZH_OUT = os.path.join(OUT_DIR, "zh.json")
EN_OUT = os.path.join(OUT_DIR, "en.json")
MSGID_OUT = os.path.join(OUT_DIR, "messages.json")
DEFAULT_OUT = os.path.join(ROOT, "rust", "src", "default_errors.json")

# 复用 gen_errdoc 的调用点扫描，保证两份脚本的"调用点"视口一致。
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gen_errdoc import scan_sites  # noqa: E402


def slug_from_en(en_text: str) -> str | None:
    """从英文翻译提取 msg_id 候选。返回 None 表示无法提取（需回落到 {code}_{seq}）。"""
    if not en_text:
        return None
    cleaned = re.sub(r"[^A-Za-z0-9\s]", " ", en_text)
    words = [w.lower() for w in cleaned.split() if w]
    stop = {
        "a", "an", "the", "is", "are", "was", "were", "be", "been", "being",
        "have", "has", "had", "do", "does", "did", "will", "would", "could",
        "should", "may", "might", "must", "shall", "can", "to", "of", "in",
        "for", "on", "with", "at", "by", "from", "as", "or", "and", "not",
        "invalid", "illegal", "error", "expected", "found", "missing",
        "closed", "undefined", "declared",
    }
    meaningful = [w for w in words if w not in stop and len(w) >= 2]
    if not meaningful:
        meaningful = [w for w in words if len(w) >= 2]
    if not meaningful:
        return None
    return "_".join(meaningful[:3])


def build_messages(zh_sorted: dict, en_sorted: dict) -> dict:
    """把 zh_sorted / en_sorted 转成 messages.json 结构：
    { code: { msg_id: { zh, en } } }"""
    out: dict[str, dict[str, dict[str, str]]] = {}
    for code in sorted(zh_sorted.keys()):
        zh_bucket = zh_sorted[code]
        en_bucket = en_sorted.get(code, {})
        out[code] = {}
        used_ids: set[str] = set()
        seq = 0
        for zh_tpl in sorted(zh_bucket.keys()):
            en_tpl = en_bucket.get(zh_tpl, zh_tpl)
            is_placeholder = en_tpl == zh_tpl

            msg_id = None
            if not is_placeholder:
                candidate = slug_from_en(en_tpl)
                if candidate:
                    msg_id = candidate

            if msg_id is None or msg_id in used_ids:
                seq += 1
                msg_id = f"{code}_{seq:02d}"
                while msg_id in used_ids:
                    seq += 1
                    msg_id = f"{code}_{seq:02d}"

            used_ids.add(msg_id)
            out[code][msg_id] = {
                "zh": zh_tpl,
                "en": en_tpl,
            }
    return out


def main():
    # 已有英文翻译基础：从上一次生成的 en.json 继承 {code: {zh: en}}
    en_base: dict[str, dict[str, str]] = {}
    if os.path.exists(EN_OUT):
        try:
            en_base = json.load(open(EN_OUT, encoding="utf-8"))
        except Exception:
            en_base = {}

    # 以源码调用点为准：所有 (code, zh) 必须出现在对应语言文件中。
    rules = scan_sites()
    # CLI 直出条目（sumary / 文件不存在），scan_sites 里 zh 为 None，这里单独补入。
    extra_cli = {
        ("SUMMARY", "{0} 个错误"): "{0} error(s)",
        ("FILE_NOT_FOUND", "找不到文件 {0}"): "file not found: {0}",
    }

    zh_obj: dict[str, dict[str, str]] = {}  # code -> {zh: zh}
    en_obj: dict[str, dict[str, str]] = {}  # code -> {zh: en_or_zh_placeholder}
    added = 0
    inherited = 0

    def upsert(code: str, zh: str, en: str):
        nonlocal added, inherited
        zh_obj.setdefault(code, {})[zh] = zh
        bucket = en_obj.setdefault(code, {})
        if zh in bucket:
            return  # 已有翻译，保留
        if en and en != zh:
            bucket[zh] = en
            inherited += 1
        else:
            bucket[zh] = zh  # 中文占位
            added += 1

    for (code, zh), _rule in rules.items():
        if zh is None:
            continue
        upsert(code, zh, en_base.get(code, {}).get(zh, zh))

    for (code, zh), en in extra_cli.items():
        upsert(code, zh, en)

    # 按错误码升序排列输出（字符串排序，E1001 < E1002 < ... < E2001 ...）；
    # 同一 code 下的多条 zh 模板也按 zh 字符串升序排列，输出稳定可比较。
    zh_sorted = {code: dict(sorted(zh_obj[code].items())) for code in sorted(zh_obj.keys())}
    en_sorted = {code: dict(sorted(en_obj[code].items())) for code in sorted(en_obj.keys())}

    # 写入按语言拆分的文件
    os.makedirs(OUT_DIR, exist_ok=True)
    zh_text = json.dumps(zh_sorted, ensure_ascii=False, indent=2) + "\n"
    en_text = json.dumps(en_sorted, ensure_ascii=False, indent=2) + "\n"
    open(ZH_OUT, "w", encoding="utf-8", newline="\n").write(zh_text)
    open(EN_OUT, "w", encoding="utf-8", newline="\n").write(en_text)

    # 生成统一多语言文件 messages.json：{ code: { msg_id: { zh, en } } }
    messages = build_messages(zh_sorted, en_sorted)
    messages_text = json.dumps(messages, ensure_ascii=False, indent=2) + "\n"
    open(MSGID_OUT, "w", encoding="utf-8", newline="\n").write(messages_text)

    # 内嵌 fallback：{"zh": zh_sorted, "en": en_sorted}
    default_obj = {"zh": zh_sorted, "en": en_sorted}
    default_text = json.dumps(default_obj, ensure_ascii=False, indent=2) + "\n"
    os.makedirs(os.path.dirname(DEFAULT_OUT), exist_ok=True)
    open(DEFAULT_OUT, "w", encoding="utf-8", newline="\n").write(default_text)

    total_zh = sum(len(v) for v in zh_obj.values())
    total_en = sum(len(v) for v in en_obj.values())
    total_msg = sum(len(v) for v in messages.values())
    print(f"已生成 {ZH_OUT}（{len(zh_obj)} 个码 / {total_zh} 条中文模板）")
    print(f"已生成 {EN_OUT}（{len(en_obj)} 个码 / {total_en} 条英文翻译；继承 {inherited} 条，自动补全 {added} 条，en 缺失者为中文占位）")
    print(f"已生成 {MSGID_OUT}（{len(messages)} 个码 / {total_msg} 条多语言条目）")
    print(f"内嵌回退源已同步: {DEFAULT_OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
