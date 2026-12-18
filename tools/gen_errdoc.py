#!/usr/bin/env python3
"""生成 docs/ERRORS.md（多语言错误清单）并校验目录与调用点的一致性。

单一事实源：
  - 外部多语言配置：axc/loc/zh.json、axc/loc/en.json（{ code: { zh模板: 对应语言模板 } }，
    支持同一 code 下多条不同语境的模板；涵盖 E 错误码与 W 警告码）
  - 调用点中文模板：rust/src 各报错调用点（`.err` / `.fail` / 直接 `d.error(...)`）

用法：python tools/gen_errdoc.py
  - 读取 axc/loc/zh.json / axc/loc/en.json 作为目录源；
  - 扫描调用点，若目录缺条目或调用点缺翻译则报错退出；
  - 生成 docs/ERRORS.md（码 + 中文释义 + 英文释义 + 出处）。
"""
import os, re, sys, collections, datetime, json

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = os.path.join(ROOT, "rust", "src")
LOC_DIR = os.path.join(ROOT, "axc", "loc")
ZH_JSON = os.path.join(LOC_DIR, "zh.json")
EN_JSON = os.path.join(LOC_DIR, "en.json")
OUT = os.path.join(ROOT, "docs", "ERRORS.md")


def split_args(s):
    args, depth, cur, i = [], 0, "", 0
    instr = esc = False
    while i < len(s):
        ch = s[i]
        if instr:
            cur += ch
            if esc: esc = False
            elif ch == '\\': esc = True
            elif ch == '"': instr = False
            i += 1; continue
        if ch == '"': instr = True; cur += ch; i += 1; continue
        if ch in '([{': depth += 1
        elif ch in ')]}': depth -= 1
        if ch == ',' and depth == 0:
            args.append(cur.strip()); cur = ""; i += 1; continue
        cur += ch; i += 1
    if cur.strip(): args.append(cur.strip())
    return args


def call_bodies(src, name):
    pat = re.compile(r'\.(%s)\s*\(' % name)
    for m in pat.finditer(src):
        depth, i, instr, esc = 1, m.end(), False, False
        start = i
        while i < len(src) and depth > 0:
            ch = src[i]
            if instr:
                if esc: esc = False
                elif ch == '\\': esc = True
                elif ch == '"': instr = False
                i += 1; continue
            if ch == '"': instr = True; i += 1; continue
            if ch == '(': depth += 1
            elif ch == ')': depth -= 1
            i += 1
        if depth == 0:
            yield src[start:i-1]


STR_LIT = re.compile(r'^"((?:[^"\\]|\\.)*)"$')


def lit(x):
    m = STR_LIT.match(x)
    return m.group(1) if m else None


def unesc(z):
    return z.replace('\\n', '\n').replace('\\t', '\t').replace('\\"', '"').replace('\\\\', '\\')


def load_catalog(zh_path, en_path):
    """读 axc/loc/zh.json + axc/loc/en.json -> {(code, zh): en}。

    zh.json: { code: { zh_template: zh_template } }
    en.json: { code: { zh_template: en_translation } }（缺失者回退 zh 模板）
    """
    with open(zh_path, encoding="utf-8") as f:
        zh_raw = json.load(f)
    with open(en_path, encoding="utf-8") as f:
        en_raw = json.load(f)
    entries = {}
    for code, zh_map in zh_raw.items():
        en_map = en_raw.get(code, {})
        for zh_tpl, _ in zh_map.items():
            en_tpl = en_map.get(zh_tpl, zh_tpl)
            entries[(code, zh_tpl)] = en_tpl
    return entries


def scan_sites():
    """扫描 rust/src 调用点 -> {(code, zh): rule}（zh 已还原转义）。"""
    rules = {}
    files = []
    for dp, _, fns in os.walk(SRC):
        for fn in fns:
            if fn.endswith(".rs"):
                files.append(os.path.join(dp, fn))
    for f in sorted(files):
        rel = os.path.relpath(f, SRC)
        src = open(f, encoding="utf-8").read()
        for body in call_bodies(src, "err_dummy"):
            a = split_args(body)
            if len(a) == 4 and lit(a[0]) and lit(a[2]):
                k = (a[0].strip('"'), unesc(lit(a[2])))
                rules.setdefault(k, lit(a[1]))
        for body in call_bodies(src, "err"):
            a = split_args(body)
            if len(a) == 6 and lit(a[0]) and lit(a[1]):
                k = (a[0].strip('"'), unesc(lit(a[1])))
                rules.setdefault(k, lit(a[4]))
            elif len(a) == 5 and lit(a[0]) and lit(a[3]):
                k = (a[0].strip('"'), unesc(lit(a[3])))
                rules.setdefault(k, lit(a[2]))
        for body in call_bodies(src, "warn"):
            a = split_args(body)
            if len(a) == 5 and lit(a[0]) and lit(a[3]):
                k = (a[0].strip('"'), unesc(lit(a[3])))
                rules.setdefault(k, lit(a[2]))
        for body in call_bodies(src, "fail"):
            a = split_args(body)
            if len(a) == 5 and lit(a[0]) and lit(a[3]):
                k = (a[0].strip('"'), unesc(lit(a[3])))
                rules.setdefault(k, lit(a[2]))
        for body in call_bodies(src, "error"):
            a = split_args(body)
            # 直接 d.error(...)：模板在 tr(...) 里，只能抽 code，zh 不可见
            if len(a) >= 9 and lit(a[0]):
                rules.setdefault((lit(a[0]), None), lit(a[-1]))
    return rules


def main():
    catalog = load_catalog(ZH_JSON, EN_JSON)
    rules = scan_sites()

    # 直接调用站点的模板不在扫描范围（写在 tr(...) 内），补充已知条目
    extra = {
        ("SUMMARY", "{0} 个错误"): "CLI",
        ("FILE_NOT_FOUND", "找不到文件 {0}"): "CLI",
    }
    for k, v in extra.items():
        rules.setdefault(k, v)

    # 1. 调用点出现但目录里没有对应条目 -> 缺翻译
    missing_in_json = []
    for (code, zh), rule in rules.items():
        if zh is None:
            continue
        if (code, zh) not in catalog:
            missing_in_json.append((code, zh, rule))
    if missing_in_json:
        print(f"!! 以下 {len(missing_in_json)} 个调用点在 axc/errors.json 中缺少对应条目：")
        for code, zh, rule in missing_in_json[:30]:
            print(f"   {code}  {zh!r}  (rule={rule})")
        if len(missing_in_json) > 30:
            print("   …")
        return 1

    # 2. 目录里有但调用点从未出现 -> 目录漂移（提示，不阻断）
    called = {(c, z) for (c, z) in rules if z is not None}
    drifted = [(c, z) for (c, z) in catalog if (c, z) not in called and (c, z) not in extra]
    if drifted:
        print(f"## {len(drifted)} 条目录条目未在任何调用点出现（可能已废弃，可人工核对）")
        for c, z in drifted[:30]:
            print(f"   {c}  {z!r}")
        if len(drifted) > 30:
            print("   …")

    # 按码分组生成 markdown
    by_code = collections.OrderedDict()
    for (code, zh), en in catalog.items():
        by_code.setdefault(code, []).append((zh, en))

    lines = [
        "<!-- 本文件由 tools/gen_errdoc.py 生成，请勿手改；修改诊断文案后重新运行。 -->",
        "<!-- 生成时间：%s -->" % datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S"),
        "",
        "# axlang 错误码清单（多语言）",
        "",
        "诊断码按组件分段：`E1xxx` 词法 / `E2xxx` 语法 / `E3xxx` 声明与模块 /",
        "`E4xxx` 类型与表达式 / `E5xxx` 转换与装箱 / `E6xxx` match 与错误传播 /",
        "`E7xxx` 所有权与借用。输出语言由 `--lang` / `AXC_LANG` / `axc.toml`（`lang = \"zh\"`）决定，默认英文。",
        "",
        "目录来源：`axc/errors.json`（同码可多条，保留不同语境的措辞）。",
        "",
        "共 %d 个码、%d 条文案。" % (len(by_code), len(catalog)),
        "",
    ]
    desc = {
        "E1": "词法", "E2": "语法", "E3": "声明 / 模块", "E4": "类型与表达式",
        "E5": "转换 / 装箱", "E6": "match / 错误传播", "E7": "所有权 / 借用",
        "SUMMARY": "CLI", "FILE_NOT_FOUND": "CLI",
        "W1": "警告",
    }
    cur = None
    for code in sorted(by_code, key=lambda c: (c[0], int(c[1:]) if c[1:].isdigit() else 9999)):
        seg = code[:2] if code.startswith("E") or code.startswith("W") else code
        if seg != cur:
            cur = seg
            lines.append("## %s（%s）" % (seg, desc.get(seg, seg)))
            lines.append("")
            lines.append("| 码 | 中文 | English | 出处（首个调用点） |")
            lines.append("|---|---|---|---|")
        for zh, en in by_code[code]:
            r = rules.get((code, zh)) or rules.get((code, None)) or ""
            zh_show = zh.replace("|", "\\|").replace("\n", "<br>")
            en_show = en.replace("\n", "<br>").replace("|", "\\|")
            if r:
                lines.append("| `%s` | %s | %s | %s |" % (code, zh_show, en_show, r))
            else:
                lines.append("| `%s` | %s | %s | — |" % (code, zh_show, en_show))
        lines.append("")
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    open(OUT, "w", encoding="utf-8", newline="\n").write("\n".join(lines))
    print("已生成 %s（%d 码 / %d 条）" % (os.path.relpath(OUT, ROOT), len(by_code), len(catalog)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
