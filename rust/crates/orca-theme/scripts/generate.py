#!/usr/bin/env python3
"""Generate Rust design-token, styleguide, and i18n manifest tables for `orca-theme`.

Sources of truth:
  - src/renderer/src/assets/main.css
  - docs/STYLEGUIDE.md
  - src/shared/i18n/ui-language.ts
  - src/shared/i18n/ui-locale.ts
  - src/renderer/src/i18n/supported-languages.ts
  - src/renderer/src/i18n/locales/*.json

Usage:
  python3 rust/crates/orca-theme/scripts/generate.py
  python3 rust/crates/orca-theme/scripts/generate.py --check
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import shutil
import subprocess
import sys
from typing import Dict, List, Optional, Tuple

SCRIPT_DIR = pathlib.Path(__file__).resolve().parent
CRATE_DIR = SCRIPT_DIR.parent
REPO_ROOT = CRATE_DIR.parent.parent.parent
OUT_DIR = CRATE_DIR / "src" / "generated"

MAIN_CSS = REPO_ROOT / "src" / "renderer" / "src" / "assets" / "main.css"
STYLEGUIDE_MD = REPO_ROOT / "docs" / "STYLEGUIDE.md"
UI_LANGUAGE_TS = REPO_ROOT / "src" / "shared" / "i18n" / "ui-language.ts"
UI_LOCALE_TS = REPO_ROOT / "src" / "shared" / "i18n" / "ui-locale.ts"
SUPPORTED_LANGS_TS = REPO_ROOT / "src" / "renderer" / "src" / "i18n" / "supported-languages.ts"
LOCALES_DIR = REPO_ROOT / "src" / "renderer" / "src" / "i18n" / "locales"

ROOT_PX = 16.0
RGBA = Tuple[float, float, float, float]


def rust_str(s: str) -> str:
    return json.dumps(s, ensure_ascii=False)


def fmt_f32(v: float) -> str:
    if abs(v) < 1e-9:
        return "0.0"
    formatted = f"{v:.6f}".rstrip("0").rstrip(".")
    if "." not in formatted:
        formatted += ".0"
    return formatted


def strip_css_comments(text: str) -> str:
    return re.sub(r"/\*.*?\*/", "", text, flags=re.S)


def parse_css_props(body: str) -> List[Tuple[str, str]]:
    props: List[Tuple[str, str]] = []
    for match in re.finditer(r"(--[A-Za-z0-9_-]+)\s*:\s*([^;]+);", body):
        name = match.group(1)
        val = " ".join(match.group(2).split())
        props.append((name, val))
    return props


def merge_props(target: Dict[str, str], props: List[Tuple[str, str]]) -> None:
    for name, val in props:
        target[name] = val


def parse_main_css(css_text: str) -> Dict[str, Dict[str, str]]:
    clean = strip_css_comments(css_text)
    theme: Dict[str, str] = {}
    theme_inline: Dict[str, str] = {}
    root: Dict[str, str] = {}
    light: Dict[str, str] = {}
    dark: Dict[str, str] = {}

    i = 0
    n = len(clean)
    while i < n:
        if clean[i] == "{":
            j = i - 1
            while j >= 0 and clean[j] not in "};":
                j -= 1
            sel = " ".join(clean[j + 1 : i].split())
            items = [s.strip() for s in sel.split(",")]
            depth = 1
            k = i + 1
            while k < n and depth > 0:
                if clean[k] == "{":
                    depth += 1
                elif clean[k] == "}":
                    depth -= 1
                k += 1
            body = clean[i + 1 : k - 1]
            props = parse_css_props(body)
            if sel == "@theme":
                merge_props(theme, props)
            elif sel == "@theme inline":
                merge_props(theme_inline, props)
            else:
                if ":root" in items:
                    merge_props(root, props)
                if ".light" in items:
                    merge_props(light, props)
                if ".dark" in items:
                    merge_props(dark, props)
            i = k
        else:
            i += 1

    return {
        "theme": theme,
        "theme_inline": theme_inline,
        "root": root,
        "light": light,
        "dark": dark,
    }


def split_top_level(s: str, sep: str = ",") -> List[str]:
    parts: List[str] = []
    depth = 0
    start = 0
    for idx, ch in enumerate(s):
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        elif ch == sep and depth == 0:
            parts.append(s[start:idx].strip())
            start = idx + 1
    parts.append(s[start:].strip())
    return parts


def parse_hex(s: str) -> Optional[RGBA]:
    h = s[1:]
    if len(h) == 3:
        r, g, b = (int(c * 2, 16) / 255.0 for c in h)
        return (r, g, b, 1.0)
    if len(h) == 6:
        return (
            int(h[0:2], 16) / 255.0,
            int(h[2:4], 16) / 255.0,
            int(h[4:6], 16) / 255.0,
            1.0,
        )
    if len(h) == 8:
        return (
            int(h[0:2], 16) / 255.0,
            int(h[2:4], 16) / 255.0,
            int(h[4:6], 16) / 255.0,
            int(h[6:8], 16) / 255.0,
        )
    return None


def parse_alpha(tok: str) -> float:
    tok = tok.strip()
    if tok.endswith("%"):
        return max(0.0, min(1.0, float(tok[:-1]) / 100.0))
    return max(0.0, min(1.0, float(tok)))


def parse_rgb_fn(inner: str) -> Optional[RGBA]:
    if inner.lower().startswith("from "):
        return None
    if "/" in inner:
        left, right = inner.split("/", 1)
        alpha = parse_alpha(right)
    else:
        left, alpha = inner, None
    parts = [p.strip() for p in left.split(",")] if "," in left else left.split()
    if len(parts) not in (3, 4):
        return None

    def chan(p: str) -> float:
        if p.endswith("%"):
            return max(0.0, min(1.0, float(p[:-1]) / 100.0))
        return max(0.0, min(1.0, float(p) / 255.0))

    a = alpha if alpha is not None else (parse_alpha(parts[3]) if len(parts) == 4 else 1.0)
    return (chan(parts[0]), chan(parts[1]), chan(parts[2]), a)


def hue_to_rgb(p: float, q: float, t: float) -> float:
    if t < 0.0:
        t += 1.0
    if t > 1.0:
        t -= 1.0
    if t < 1.0 / 6.0:
        return p + (q - p) * 6.0 * t
    if t < 0.5:
        return q
    if t < 2.0 / 3.0:
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0
    return p


def parse_hsl_fn(inner: str) -> Optional[RGBA]:
    if "/" in inner:
        left, right = inner.split("/", 1)
        alpha = parse_alpha(right)
    else:
        left, alpha = inner, None
    parts = [p.strip() for p in left.split(",")] if "," in left else left.split()
    if len(parts) not in (3, 4):
        return None
    h = (float(parts[0].removesuffix("deg")) % 360.0) / 360.0
    s = max(0.0, min(1.0, float(parts[1].removesuffix("%")) / 100.0))
    l = max(0.0, min(1.0, float(parts[2].removesuffix("%")) / 100.0))
    a = alpha if alpha is not None else (parse_alpha(parts[3]) if len(parts) == 4 else 1.0)
    if s == 0.0:
        return (l, l, l, a)
    q = l * (1.0 + s) if l < 0.5 else l + s - l * s
    p = 2.0 * l - q
    return (
        hue_to_rgb(p, q, h + 1.0 / 3.0),
        hue_to_rgb(p, q, h),
        hue_to_rgb(p, q, h - 1.0 / 3.0),
        a,
    )


def strip_fn(expr: str, name: str) -> Optional[str]:
    prefix = f"{name}("
    if expr.startswith(prefix) and expr.endswith(")"):
        return expr[len(prefix) : -1].strip()
    return None


def resolve_length_px(name: str, env: Dict[str, str], depth: int = 0) -> float:
    if depth > 12:
        raise ValueError(f"recursive length token: {name}")
    expr = env[name].strip()
    return eval_length_expr(expr, env, depth + 1)


def eval_length_expr(expr: str, env: Dict[str, str], depth: int = 0) -> float:
    expr = expr.strip()
    inner = strip_fn(expr, "var")
    if inner is not None:
        args = split_top_level(inner)
        ref = args[0].strip()
        if ref in env:
            return resolve_length_px(ref, env, depth + 1)
        if len(args) > 1:
            return eval_length_expr(args[1], env, depth + 1)
        raise ValueError(f"unresolved var in length: {expr}")
    inner = strip_fn(expr, "calc")
    if inner is not None:
        if "*" in inner:
            lhs, rhs = inner.split("*", 1)
            return eval_length_expr(lhs, env, depth + 1) * float(rhs.strip())
        if "/" in inner:
            lhs, rhs = inner.split("/", 1)
            return eval_length_expr(lhs, env, depth + 1) / float(rhs.strip())
        raise ValueError(f"unsupported calc expression: {expr}")
    if expr.endswith("rem"):
        return float(expr[:-3]) * ROOT_PX
    if expr.endswith("px"):
        return float(expr[:-2])
    return float(expr)


def resolve_color_expr(expr: str, env: Dict[str, str], depth: int = 0) -> Tuple[str, object]:
    """Returns ('rgba', RGBA) | ('ext', '--var-name') | ('dyn', expr)."""
    if depth > 16:
        return ("dyn", expr)
    expr = expr.strip()
    low = expr.lower()
    if low == "transparent":
        return ("rgba", (0.0, 0.0, 0.0, 0.0))
    if low == "black":
        return ("rgba", (0.0, 0.0, 0.0, 1.0))
    if low == "white":
        return ("rgba", (1.0, 1.0, 1.0, 1.0))
    if expr.startswith("#"):
        parsed = parse_hex(expr)
        return ("rgba", parsed) if parsed else ("dyn", expr)

    rgb_inner = strip_fn(expr, "rgb")
    if rgb_inner is None:
        rgb_inner = strip_fn(expr, "rgba")
    if rgb_inner is not None:
        parsed = parse_rgb_fn(rgb_inner)
        if parsed is not None:
            return ("rgba", parsed)
        return ("dyn", expr)

    hsl_inner = strip_fn(expr, "hsl")
    if hsl_inner is None:
        hsl_inner = strip_fn(expr, "hsla")
    if hsl_inner is not None:
        parsed = parse_hsl_fn(hsl_inner)
        if parsed is not None:
            return ("rgba", parsed)
        return ("dyn", expr)

    var_inner = strip_fn(expr, "var")
    if var_inner is not None:
        args = split_top_level(var_inner)
        ref = args[0].strip()
        if ref in env:
            return resolve_color_expr(env[ref], env, depth + 1)
        if len(args) > 1:
            return resolve_color_expr(args[1], env, depth + 1)
        return ("ext", ref)

    mix_inner = strip_fn(expr, "color-mix")
    if mix_inner is not None:
        args = split_top_level(mix_inner)
        if len(args) != 3 or args[0].strip().lower() != "in srgb":
            return ("dyn", expr)
        def expand_pct_var(part: str) -> str:
            return re.sub(
                r"var\(\s*(--[A-Za-z0-9_-]+)\s*\)",
                lambda m: env.get(m.group(1), m.group(0)),
                part,
            )
        left_part = expand_pct_var(args[1].strip())
        right_part = expand_pct_var(args[2].strip())
        m_left = re.match(r"^(.*\S)\s+([0-9.]+)%$", left_part)
        m_right = re.match(r"^(.*\S)\s+([0-9.]+)%$", right_part)
        if m_left and not m_right:
            p1 = float(m_left.group(2)) / 100.0
            p2 = 1.0 - p1
            c1_expr, c2_expr = m_left.group(1), right_part
        elif m_left and m_right:
            p1 = float(m_left.group(2)) / 100.0
            p2 = float(m_right.group(2)) / 100.0
            c1_expr, c2_expr = m_left.group(1), m_right.group(1)
        else:
            return ("dyn", expr)
        r1 = resolve_color_expr(c1_expr, env, depth + 1)
        r2 = resolve_color_expr(c2_expr, env, depth + 1)
        if r1[0] != "rgba" or r2[0] != "rgba":
            return ("dyn", expr)
        c1: RGBA = r1[1]  # type: ignore[assignment]
        c2: RGBA = r2[1]  # type: ignore[assignment]
        psum = p1 + p2
        if psum <= 0.0:
            return ("rgba", (0.0, 0.0, 0.0, 0.0))
        a = (c1[3] * p1 + c2[3] * p2) / psum
        if a <= 1e-9:
            return ("rgba", (0.0, 0.0, 0.0, 0.0))
        # CSS Color 4 premultiplied sRGB interpolation
        r = (c1[0] * c1[3] * p1 + c2[0] * c2[3] * p2) / (psum * a)
        g = (c1[1] * c1[3] * p1 + c2[1] * c2[3] * p2) / (psum * a)
        b = (c1[2] * c1[3] * p1 + c2[2] * c2[3] * p2) / (psum * a)
        return ("rgba", (r, g, b, a))

    return ("dyn", expr)


def parse_px_value(tok: str) -> float:
    tok = tok.strip()
    if tok == "0":
        return 0.0
    if tok.endswith("px"):
        return float(tok[:-2])
    if tok.endswith("rem"):
        return float(tok[:-3]) * ROOT_PX
    raise ValueError(f"unsupported shadow length: {tok}")


def parse_shadow_layers(expr: str, env: Dict[str, str]) -> List[dict]:
    expr = expr.strip()
    var_inner = strip_fn(expr, "var")
    if var_inner is not None:
        ref = split_top_level(var_inner)[0].strip()
        expr = env[ref]
    layers = []
    for raw_layer in split_top_level(expr, ","):
        # Tokenize keeping parentheses grouped
        tokens: List[str] = []
        depth = 0
        buf = []
        for ch in raw_layer:
            if ch == "(":
                depth += 1
                buf.append(ch)
            elif ch == ")":
                depth -= 1
                buf.append(ch)
            elif ch.isspace() and depth == 0:
                if buf:
                    tokens.append("".join(buf))
                    buf = []
            else:
                buf.append(ch)
        if buf:
            tokens.append("".join(buf))

        inset = False
        lengths: List[float] = []
        color: RGBA = (0.0, 0.0, 0.0, 1.0)
        for tok in tokens:
            if tok == "inset":
                inset = True
            elif tok.startswith(("rgb(", "rgba(", "hsl(", "hsla(", "#", "var(")):
                res = resolve_color_expr(tok, env)
                if res[0] != "rgba":
                    raise ValueError(f"unresolved shadow color: {tok}")
                color = res[1]  # type: ignore[assignment]
            else:
                lengths.append(parse_px_value(tok))
        while len(lengths) < 4:
            lengths.append(0.0)
        layers.append(
            {
                "offset_x": lengths[0],
                "offset_y": lengths[1],
                "blur": lengths[2],
                "spread": lengths[3],
                "color": color,
                "inset": inset,
            }
        )
    return layers


def fmt_rgba(c: RGBA) -> str:
    return f"Rgba::new({fmt_f32(c[0])}, {fmt_f32(c[1])}, {fmt_f32(c[2])}, {fmt_f32(c[3])})"


def fmt_color_value(res: Tuple[str, object]) -> str:
    kind, val = res
    if kind == "rgba":
        return f"ColorValue::Rgba({fmt_rgba(val)})"  # type: ignore[arg-type]
    if kind == "ext":
        return f"ColorValue::ExternalRef({rust_str(str(val))})"
    return f"ColorValue::Dynamic({rust_str(str(val))})"


def fmt_shadow_layers(name: str, layers: List[dict]) -> str:
    items = []
    for layer in layers:
        items.append(
            "    ShadowLayer {\n"
            f"        offset_x: {fmt_f32(layer['offset_x'])},\n"
            f"        offset_y: {fmt_f32(layer['offset_y'])},\n"
            f"        blur: {fmt_f32(layer['blur'])},\n"
            f"        spread: {fmt_f32(layer['spread'])},\n"
            f"        color: {fmt_rgba(layer['color'])},\n"
            f"        inset: {'true' if layer['inset'] else 'false'},\n"
            "    },"
        )
    return f"const {name}: &[ShadowLayer] = &[\n" + "\n".join(items) + "\n];"


COLOR_FIELDS: List[Tuple[str, str]] = [
    ("background", "--background"),
    ("foreground", "--foreground"),
    ("card", "--card"),
    ("card_foreground", "--card-foreground"),
    ("popover", "--popover"),
    ("popover_foreground", "--popover-foreground"),
    ("primary", "--primary"),
    ("primary_foreground", "--primary-foreground"),
    ("secondary", "--secondary"),
    ("secondary_foreground", "--secondary-foreground"),
    ("muted", "--muted"),
    ("muted_foreground", "--muted-foreground"),
    ("quiet_banner_surface", "--quiet-banner-surface"),
    ("accent", "--accent"),
    ("accent_foreground", "--accent-foreground"),
    ("destructive", "--destructive"),
    ("destructive_foreground", "--destructive-foreground"),
    ("border", "--border"),
    ("input", "--input"),
    ("ring", "--ring"),
    ("editor_surface", "--editor-surface"),
    ("floating_surface", "--floating-surface"),
    ("dialog_surface", "--dialog-surface"),
    ("panel_surface", "--panel-surface"),
    ("floating_border", "--floating-border-default"),
    ("panel_border", "--panel-border-default"),
    ("menu_border", "--menu-border-default"),
    ("menu_separator", "--menu-separator-default"),
    ("sidebar", "--sidebar"),
    ("sidebar_foreground", "--sidebar-foreground"),
    ("sidebar_primary", "--sidebar-primary"),
    ("sidebar_primary_foreground", "--sidebar-primary-foreground"),
    ("sidebar_accent", "--sidebar-accent"),
    ("sidebar_accent_foreground", "--sidebar-accent-foreground"),
    ("sidebar_border", "--sidebar-border"),
    ("sidebar_ring", "--sidebar-ring"),
    ("worktree_sidebar", "--worktree-sidebar"),
    ("worktree_sidebar_foreground", "--worktree-sidebar-foreground"),
    ("worktree_sidebar_accent", "--worktree-sidebar-accent"),
    ("worktree_sidebar_accent_foreground", "--worktree-sidebar-accent-foreground"),
    ("worktree_sidebar_border", "--worktree-sidebar-border"),
    ("worktree_sidebar_section_divider", "--worktree-sidebar-section-divider"),
    ("worktree_sidebar_ring", "--worktree-sidebar-ring"),
    ("status_success", "--status-success"),
    ("status_warning", "--status-warning"),
    ("status_warning_text", "--status-warning-text"),
    ("callout_note", "--callout-note"),
    ("callout_important", "--callout-important"),
    ("theme_accent_foreground", "--theme-accent-foreground"),
    ("unread", "--unread"),
    ("unread_inverse", "--unread-inverse"),
    ("unread_bell", "--unread-bell"),
    ("activity_bell_dot", "--activity-bell-dot"),
    ("agent_question", "--agent-question"),
    ("agent_working", "--agent-working"),
    ("agent_working_text", "--agent-working-text"),
    ("agent_question_text", "--agent-question-text"),
    ("ai_action_accent", "--ai-action-accent"),
    ("workspace_status_done", "--workspace-status-done"),
    ("workspace_status_review", "--workspace-status-review"),
    ("workspace_status_progress", "--workspace-status-progress"),
    ("git_decoration_added", "--git-decoration-added"),
    ("git_decoration_modified", "--git-decoration-modified"),
    ("git_decoration_deleted", "--git-decoration-deleted"),
    ("git_decoration_renamed", "--git-decoration-renamed"),
    ("git_decoration_untracked", "--git-decoration-untracked"),
    ("git_decoration_copied", "--git-decoration-copied"),
    ("git_decoration_ignored", "--git-decoration-ignored"),
    ("git_graph_ref", "--git-graph-ref"),
    ("git_graph_remote_ref", "--git-graph-remote-ref"),
    ("git_graph_base_ref", "--git-graph-base-ref"),
    ("git_graph_lane_1", "--git-graph-lane-1"),
    ("git_graph_lane_2", "--git-graph-lane-2"),
    ("git_graph_lane_3", "--git-graph-lane-3"),
    ("git_graph_lane_4", "--git-graph-lane-4"),
    ("git_graph_lane_5", "--git-graph-lane-5"),
    ("split_divider", "--split-divider"),
    ("split_divider_hover", "--split-divider-hover"),
    ("app_canvas", "--app-canvas"),
    ("toolbar_field", "--toolbar-field"),
    ("strip_border", "--strip-border"),
    ("tab_active", "--tab-active"),
    ("annotation_highlight", "--annotation-highlight"),
    ("markdown_search_match", "--markdown-search-match"),
    ("markdown_search_match_active", "--markdown-search-match-active"),
    ("brand_mark", "--brand-mark"),
    ("brand_mark_foreground", "--brand-mark-foreground"),
    ("discord_mention", "--discord-mention"),
    ("discord_mention_foreground", "--discord-mention-foreground"),
    ("media_scrim", "--media-scrim"),
    ("media_canvas", "--media-canvas"),
    ("media_canvas_foreground", "--media-canvas-foreground"),
    ("media_surface", "--media-surface"),
    ("media_surface_hover", "--media-surface-hover"),
    ("media_surface_border", "--media-surface-border"),
    ("media_paper", "--media-paper"),
    ("media_paper_foreground", "--media-paper-foreground"),
    ("media_paper_muted", "--media-paper-muted"),
    ("media_paper_border", "--media-paper-border"),
    ("media_paper_hover", "--media-paper-hover"),
    ("media_note", "--media-note"),
    ("media_note_hover", "--media-note-hover"),
    ("media_note_foreground", "--media-note-foreground"),
    ("media_note_edge", "--media-note-edge"),
    ("media_note_halo", "--media-note-halo"),
    ("media_note_ring", "--media-note-ring"),
    ("media_note_selected", "--media-note-selected"),
    ("notice_surface", "--notice-surface"),
    ("notice_border", "--notice-border"),
    ("notice_description", "--notice-description"),
]


def fmt_entries_const(name: str, mapping: Dict[str, str]) -> str:
    lines = [
        f"    CssTokenEntry {{ name: {rust_str(k)}, value: {rust_str(v)} }},"
        for k, v in sorted(mapping.items())
    ]
    return f"pub const {name}: &[CssTokenEntry] = &[\n" + "\n".join(lines) + "\n];"


def generate_tokens_rs(css_text: str) -> str:
    parsed = parse_main_css(css_text)
    theme = parsed["theme"]
    theme_inline = parsed["theme_inline"]
    root = parsed["root"]
    light_extra = parsed["light"]
    dark_extra = parsed["dark"]

    light_env = dict(root)
    light_env.update(light_extra)
    light_env.update(theme)
    light_env.update(theme_inline)

    dark_env = dict(root)
    dark_env.update(dark_extra)
    dark_env.update(theme)
    dark_env.update(theme_inline)

    def font_size_literal(key: str) -> str:
        rem_val = eval_length_expr(theme[key], light_env) / ROOT_PX
        lh_key = f"{key}--line-height"
        lh = eval_length_expr(theme[lh_key], light_env)
        return (
            "FontSize {\n"
            f"        rem: {fmt_f32(rem_val)},\n"
            f"        px: {fmt_f32(rem_val * ROOT_PX)},\n"
            f"        line_height: {fmt_f32(lh)},\n"
            "    }"
        )

    def colors_literal(env: Dict[str, str]) -> str:
        lines = []
        for field, css_var in COLOR_FIELDS:
            res = resolve_color_expr(env[css_var], env)
            lines.append(f"        {field}: {fmt_color_value(res)},")
        return "ThemeColors {\n" + "\n".join(lines) + "\n    }"

    shadow_floating = parse_shadow_layers(light_env["--shadow-floating"], light_env)
    shadow_notice_light = parse_shadow_layers(light_env["--notice-shadow"], light_env)
    shadow_notice_dark = parse_shadow_layers(dark_env["--notice-shadow"], dark_env)
    shadow_banner_light = parse_shadow_layers(light_env["--bot-home-banner-shadow"], light_env)
    shadow_banner_dark = parse_shadow_layers(dark_env["--bot-home-banner-shadow"], dark_env)

    radius_base = resolve_length_px("--radius", light_env)
    radius_literal = (
        "pub const RADIUS_TOKENS: RadiusTokens = RadiusTokens {\n"
        f"    base: {fmt_f32(radius_base)},\n"
        f"    sm: {fmt_f32(resolve_length_px('--radius-sm', light_env))},\n"
        f"    md: {fmt_f32(resolve_length_px('--radius-md', light_env))},\n"
        f"    lg: {fmt_f32(resolve_length_px('--radius-lg', light_env))},\n"
        f"    xl: {fmt_f32(resolve_length_px('--radius-xl', light_env))},\n"
        f"    xl2: {fmt_f32(resolve_length_px('--radius-2xl', light_env))},\n"
        f"    xl3: {fmt_f32(resolve_length_px('--radius-3xl', light_env))},\n"
        f"    xl4: {fmt_f32(resolve_length_px('--radius-4xl', light_env))},\n"
        f"    shell_card: {fmt_f32(resolve_length_px('--shell-card-radius', light_env))},\n"
        "};"
    )

    spacing_literal = (
        "pub const SPACING_TOKENS: SpacingTokens = SpacingTokens {\n"
        f"    workspace_tab_row_height: {fmt_f32(resolve_length_px('--workspace-tab-row-height', light_env))},\n"
        f"    card_gutter: {fmt_f32(resolve_length_px('--card-gutter', light_env))},\n"
        f"    pane_card_gap: {fmt_f32(resolve_length_px('--pane-card-gap', light_env))},\n"
        f"    tab_strip_gap: {fmt_f32(resolve_length_px('--tab-strip-gap', light_env))},\n"
        f"    tab_strip_inset: {fmt_f32(resolve_length_px('--tab-strip-inset', light_env))},\n"
        f"    pill_height: {fmt_f32(resolve_length_px('--pill-height', light_env))},\n"
        f"    split_tab_strip_height: {fmt_f32(resolve_length_px('--split-tab-strip-height', light_env))},\n"
        f"    pane_card_header_height: {fmt_f32(resolve_length_px('--pane-card-header-height', light_env))},\n"
        f"    divider_grab_reach: {fmt_f32(resolve_length_px('--divider-grab-reach', light_env))},\n"
        f"    app_header_height: {fmt_f32(resolve_length_px('--app-header-height', light_env))},\n"
        f"    shell_card_inset: {fmt_f32(resolve_length_px('--shell-card-inset', light_env))},\n"
        f"    chat_content_max_width: {fmt_f32(resolve_length_px('--chat-content-max-width', light_env))},\n"
        "};"
    )

    font_literal = (
        "pub const FONT_TOKENS: FontTokens = FontTokens {\n"
        f"    xs2: {font_size_literal('--text-2xs')},\n"
        f"    xs3: {font_size_literal('--text-3xs')},\n"
        f"    settings_detail: {font_size_literal('--text-settings-detail')},\n"
        f"    settings_heading: {font_size_literal('--text-settings-heading')},\n"
        f"    chat_code: {font_size_literal('--text-chat-code')},\n"
        f"    app_font_family: {rust_str(light_env['--app-font-family'])},\n"
        f"    font_sans: {rust_str(light_env['--font-sans'])},\n"
        f"    font_mono: {rust_str(light_env['--font-mono'])},\n"
        "};"
    )

    parts = [
        "// @generated by scripts/generate.py from src/renderer/src/assets/main.css — do not edit.",
        "",
        "use crate::color::{ColorValue, Rgba};",
        "use crate::tokens::{",
        "    FontSize, FontTokens, RadiusTokens, Shadow, ShadowLayer, ShadowTokens, SpacingTokens,",
        "    ThemeColors, ThemeScheme, ThemeTokens,",
        "};",
        "",
        fmt_shadow_layers("SHADOW_FLOATING_LAYERS", shadow_floating),
        "",
        fmt_shadow_layers("SHADOW_NOTICE_LIGHT_LAYERS", shadow_notice_light),
        "",
        fmt_shadow_layers("SHADOW_NOTICE_DARK_LAYERS", shadow_notice_dark),
        "",
        fmt_shadow_layers("SHADOW_BANNER_LIGHT_LAYERS", shadow_banner_light),
        "",
        fmt_shadow_layers("SHADOW_BANNER_DARK_LAYERS", shadow_banner_dark),
        "",
        spacing_literal,
        "",
        radius_literal,
        "",
        font_literal,
        "",
        "pub const LIGHT_THEME: ThemeTokens = ThemeTokens {",
        "    scheme: ThemeScheme::Light,",
        f"    colors: {colors_literal(light_env)},",
        "    spacing: SPACING_TOKENS,",
        "    radii: RADIUS_TOKENS,",
        "    fonts: FONT_TOKENS,",
        "    shadows: ShadowTokens {",
        "        floating: Shadow { layers: SHADOW_FLOATING_LAYERS },",
        "        notice: Shadow { layers: SHADOW_NOTICE_LIGHT_LAYERS },",
        "        bot_home_banner: Shadow { layers: SHADOW_BANNER_LIGHT_LAYERS },",
        "    },",
        "};",
        "",
        "pub const DARK_THEME: ThemeTokens = ThemeTokens {",
        "    scheme: ThemeScheme::Dark,",
        f"    colors: {colors_literal(dark_env)},",
        "    spacing: SPACING_TOKENS,",
        "    radii: RADIUS_TOKENS,",
        "    fonts: FONT_TOKENS,",
        "    shadows: ShadowTokens {",
        "        floating: Shadow { layers: SHADOW_FLOATING_LAYERS },",
        "        notice: Shadow { layers: SHADOW_NOTICE_DARK_LAYERS },",
        "        bot_home_banner: Shadow { layers: SHADOW_BANNER_DARK_LAYERS },",
        "    },",
        "};",
        "",
    ]
    return "\n".join(parts)


def generate_css_tokens_rs(css_text: str) -> str:
    parsed = parse_main_css(css_text)
    parts = [
        "// @generated by scripts/generate.py from src/renderer/src/assets/main.css — do not edit.",
        "",
        "use crate::tokens::CssTokenEntry;",
        "",
        fmt_entries_const("CSS_THEME_TOKENS", parsed["theme"]),
        "",
        fmt_entries_const("CSS_THEME_INLINE_TOKENS", parsed["theme_inline"]),
        "",
        fmt_entries_const("CSS_ROOT_TOKENS", parsed["root"]),
        "",
        fmt_entries_const("CSS_LIGHT_TOKENS", parsed["light"]),
        "",
        fmt_entries_const("CSS_DARK_TOKENS", parsed["dark"]),
        "",
    ]
    return "\n".join(parts)


def must_match(pattern: str, text: str, label: str, flags: int = 0) -> re.Match[str]:
    m = re.search(pattern, text, flags)
    if not m:
        raise ValueError(f"failed to extract {label}")
    return m


def generate_styleguide_rs(md_text: str) -> str:
    sans = must_match(r"Sans is `([^`]+)`", md_text, "sans font").group(1)
    elev = 3 if "Three elevation levels, no fourth" in md_text else 0
    if elev == 0:
        raise ValueError("failed to extract elevation levels from docs/STYLEGUIDE.md")
    body_px = float(must_match(r"Common:\s*(\d+(?:\.\d+)?)px body", md_text, "body px").group(1))
    sidebar_px = float(must_match(r"(\d+(?:\.\d+)?)px sidebar items", md_text, "sidebar px").group(1))
    subtext_px = float(must_match(r"(\d+(?:\.\d+)?)px sub-text", md_text, "subtext px").group(1))
    cat_px = float(must_match(r"Category labels:\s*(\d+(?:\.\d+)?)px", md_text, "category px").group(1))
    cat_track = float(must_match(r"tracking-wider` \((\d+(?:\.\d+)?)em\)", md_text, "category tracking").group(1))
    detail_px = float(must_match(r"`text-settings-detail` \((\d+(?:\.\d+)?)px\)", md_text, "settings detail px").group(1))
    heading_px = float(must_match(r"`text-settings-heading` \((\d+(?:\.\d+)?)px\)", md_text, "settings heading px").group(1))
    row_pad = float(must_match(r"about (\d+(?:\.\d+)?)px vertical padding", md_text, "row vertical padding").group(1))
    row_min = float(must_match(r"\((\d+(?:\.\d+)?)px minimum\)", md_text, "row min height").group(1))
    select_h = float(must_match(r"selects are (\d+(?:\.\d+)?)px", md_text, "select height").group(1))
    max_w = float(must_match(r"at most (\d+(?:\.\d+)?)px", md_text, "content max width").group(1))
    gutter = float(must_match(r"at least (\d+(?:\.\d+)?)px side gutters", md_text, "min side gutter").group(1))
    group_inset = float(must_match(r"one (\d+(?:\.\d+)?)px side inset", md_text, "group side inset").group(1))

    return "\n".join(
        [
            "// @generated by scripts/generate.py from docs/STYLEGUIDE.md — do not edit.",
            "",
            "use crate::tokens::StyleguideRules;",
            "",
            "pub const STYLEGUIDE: StyleguideRules = StyleguideRules {",
            f"    sans_font_family: {rust_str(sans)},",
            f"    elevation_levels: {elev},",
            f"    body_font_px: {fmt_f32(body_px)},",
            f"    sidebar_row_font_px: {fmt_f32(sidebar_px)},",
            f"    subtext_font_px: {fmt_f32(subtext_px)},",
            f"    category_label_font_px: {fmt_f32(cat_px)},",
            f"    category_label_tracking_em: {fmt_f32(cat_track)},",
            f"    settings_detail_font_px: {fmt_f32(detail_px)},",
            f"    settings_heading_font_px: {fmt_f32(heading_px)},",
            f"    settings_row_vertical_padding_px: {fmt_f32(row_pad)},",
            f"    settings_row_min_height_px: {fmt_f32(row_min)},",
            f"    settings_select_height_px: {fmt_f32(select_h)},",
            f"    settings_content_max_width_px: {fmt_f32(max_w)},",
            f"    settings_min_side_gutter_px: {fmt_f32(gutter)},",
            f"    settings_group_side_inset_px: {fmt_f32(group_inset)},",
            "};",
            "",
        ]
    )


def flatten_keys(obj: object, prefix: str = "") -> List[str]:
    if not isinstance(obj, dict):
        raise ValueError(f"expected JSON object at '{prefix}'")
    keys: List[str] = []
    for k, v in obj.items():
        full = f"{prefix}.{k}" if prefix else k
        if isinstance(v, dict):
            keys.extend(flatten_keys(v, full))
        elif isinstance(v, str):
            keys.append(full)
        else:
            raise ValueError(f"non-string value at key '{full}'")
    return keys


def sha256_sorted_keys(keys: List[str]) -> str:
    h = hashlib.sha256()
    for key in keys:
        h.update(key.encode("utf-8"))
        h.update(b"\n")
    return h.hexdigest()


def variant_name(code: str) -> str:
    parts = re.split(r"[-_]", code)
    return "".join(p[:1].upper() + p[1:] for p in parts)


def parse_ui_language_constants(ts_text: str) -> Tuple[Dict[str, str], Dict[str, str]]:
    consts: Dict[str, str] = {}
    for m in re.finditer(r"export const (UI_LANGUAGE_[A-Z_]+)\s*=\s*'([^']+)'", ts_text):
        consts[m.group(1)] = m.group(2)
    native: Dict[str, str] = {}
    block = must_match(
        r"UI_LANGUAGE_NATIVE_NAMES[^=]*=\s*\{([^}]+)\}", ts_text, "UI_LANGUAGE_NATIVE_NAMES"
    ).group(1)
    for m in re.finditer(r"\[(UI_LANGUAGE_[A-Z_]+)\]\s*:\s*'([^']+)'", block):
        native[consts[m.group(1)]] = m.group(2)
    return consts, native


def parse_supported_locales(ts_text: str) -> List[str]:
    block = must_match(
        r"SUPPORTED_UI_LOCALES\s*=\s*\[([^\]]+)\]", ts_text, "SUPPORTED_UI_LOCALES"
    ).group(1)
    return re.findall(r"'([^']+)'", block)


def parse_language_choices(ts_text: str, consts: Dict[str, str]) -> List[Tuple[str, str]]:
    block = must_match(
        r"UI_LANGUAGE_CHOICES[^=]*=\s*\[(.*?)\n\]",
        ts_text,
        "UI_LANGUAGE_CHOICES",
        flags=re.S,
    ).group(1)
    # Remove single-line comments? none needed; match value & labelKey pairs.
    choices: List[Tuple[str, str]] = []
    for m in re.finditer(
        r"value:\s*(UI_LANGUAGE_[A-Z_]+),\s*labelKey:\s*'([^']+)'", block
    ):
        choices.append((consts[m.group(1)], m.group(2)))
    return choices


def generate_i18n_manifest_rs() -> str:
    consts, native_names = parse_ui_language_constants(UI_LANGUAGE_TS.read_text("utf-8"))
    supported = parse_supported_locales(UI_LOCALE_TS.read_text("utf-8"))
    choices = parse_language_choices(SUPPORTED_LANGS_TS.read_text("utf-8"), consts)
    label_keys = dict(choices)

    en_keys = sorted(flatten_keys(json.loads((LOCALES_DIR / "en.json").read_text("utf-8"))))
    en_set = set(en_keys)
    en_hash = sha256_sorted_keys(en_keys)

    variants = []
    from_code_arms = []
    info_arms = []
    all_variants = []
    locale_infos = []

    for code in supported:
        var = variant_name(code)
        file_name = f"{code}.json"
        keys = sorted(flatten_keys(json.loads((LOCALES_DIR / file_name).read_text("utf-8"))))
        key_set = set(keys)
        missing = len(en_set - key_set)
        extra = len(key_set - en_set)
        digest = sha256_sorted_keys(keys)

        variants.append(f"    {var},")
        all_variants.append(f"Self::{var}")
        from_code_arms.append(f"            {rust_str(code)} => Some(Self::{var}),")
        info_arms.append(f"            Self::{var} => &LOCALES[{len(locale_infos)}],")
        locale_infos.append(
            "\n".join(
                [
                    "    LocaleInfo {",
                    f"        locale: Locale::{var},",
                    f"        code: {rust_str(code)},",
                    f"        native_name: {rust_str(native_names[code])},",
                    f"        label_key: {rust_str(label_keys[code])},",
                    f"        file_name: {rust_str(file_name)},",
                    f"        key_count: {len(keys)},",
                    f"        missing_from_en: {missing},",
                    f"        extra_from_en: {extra},",
                    f"        keys_sha256: {rust_str(digest)},",
                    "    },",
                ]
            )
        )

    choice_entries = []
    for code, label_key in choices:
        pref = (
            "LanguagePreference::System"
            if code == "system"
            else f"LanguagePreference::Locale(Locale::{variant_name(code)})"
        )
        choice_entries.append(
            f"    ({pref}, {rust_str(label_key)}, {rust_str(native_names[code])}),"
        )

    return "\n".join(
        [
            "// @generated by scripts/generate.py from src/shared/i18n/ and src/renderer/src/i18n/ — do not edit.",
            "",
            "use crate::i18n::{LanguagePreference, LocaleInfo};",
            "",
            'pub const DEFAULT_LOCALE_DIR_REL: &str = "src/renderer/src/i18n/locales";',
            "pub const DEFAULT_LOCALE: Locale = Locale::En;",
            f"pub const EN_KEY_COUNT: usize = {len(en_keys)};",
            f"pub const EN_KEYS_SHA256: &str = {rust_str(en_hash)};",
            "",
            "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]",
            "pub enum Locale {",
            *variants,
            "}",
            "",
            "impl Locale {",
            f"    pub const ALL: &'static [Self] = &[{', '.join(all_variants)}];",
            "",
            "    #[must_use]",
            "    pub fn from_code(code: &str) -> Option<Self> {",
            "        match code {",
            *from_code_arms,
            "            _ => None,",
            "        }",
            "    }",
            "",
            "    #[must_use]",
            "    pub const fn info(self) -> &'static LocaleInfo {",
            "        match self {",
            *info_arms,
            "        }",
            "    }",
            "",
            "    #[must_use]",
            "    pub const fn code(self) -> &'static str {",
            "        self.info().code",
            "    }",
            "",
            "    #[must_use]",
            "    pub const fn native_name(self) -> &'static str {",
            "        self.info().native_name",
            "    }",
            "}",
            "",
            "pub const LOCALES: &[LocaleInfo] = &[",
            *locale_infos,
            "];",
            "",
            "/// `(preference, label_key, native_name)` matching `UI_LANGUAGE_CHOICES`.",
            "pub const UI_LANGUAGE_CHOICES: &[(LanguagePreference, &str, &str)] = &[",
            *choice_entries,
            "];",
            "",
        ]
    )


def generate_mod_rs() -> str:
    return "\n".join(
        [
            "// @generated by scripts/generate.py — do not edit.",
            "",
            "pub mod css_tokens;",
            "pub mod i18n_manifest;",
            "pub mod styleguide;",
            "pub mod tokens;",
            "",
        ]
    )


def format_rust(source: str) -> str:
    rustfmt = shutil.which("rustfmt")
    if not rustfmt:
        return source
    proc = subprocess.run(
        [rustfmt, "--edition", "2024"],
        input=source,
        text=True,
        capture_output=True,
        check=True,
    )
    return proc.stdout


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify generated files are up to date without modifying them.",
    )
    args = parser.parse_args()

    css_text = MAIN_CSS.read_text("utf-8")
    outputs = {
        OUT_DIR / "mod.rs": format_rust(generate_mod_rs()),
        OUT_DIR / "tokens.rs": format_rust(generate_tokens_rs(css_text)),
        OUT_DIR / "css_tokens.rs": format_rust(generate_css_tokens_rs(css_text)),
        OUT_DIR / "styleguide.rs": format_rust(generate_styleguide_rs(STYLEGUIDE_MD.read_text("utf-8"))),
        OUT_DIR / "i18n_manifest.rs": format_rust(generate_i18n_manifest_rs()),
    }

    if args.check:
        stale = []
        for path, content in outputs.items():
            if not path.exists() or path.read_text("utf-8") != content:
                stale.append(str(path.relative_to(REPO_ROOT)))
        if stale:
            print("Stale generated files:", ", ".join(stale), file=sys.stderr)
            return 1
        print("Generated files are up to date.")
        return 0

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    for path, content in outputs.items():
        path.write_text(content, "utf-8")
        print(f"wrote {path.relative_to(REPO_ROOT)} ({len(content.splitlines())} lines)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
