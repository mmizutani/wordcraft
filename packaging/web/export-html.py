#!/usr/bin/env python3
"""Build WordCraft's static web editor as a single HTML file."""

import argparse
import base64
import gzip
import html
import os
import re
import subprocess
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
WEB_APP = ROOT / "apps/wordcraft-web"
TRUNK_MODULE = re.compile(
    r'<script type="module">\s*import init(?:, \* as bindings)? from '
    r"'\./(?P<name>wordcraft-web(?:-[a-f0-9]+)?)\.js';\s*"
    r"const wasm = await init\(\{ module_or_path: '\./(?P=name)_bg\.wasm' \}\);"
    r".*?</script>",
    re.DOTALL,
)
SNIPPET_IMPORT = re.compile(
    r"^(?P<binding>import (?:\* as \w+|\{[\w, ]+\}) from )"
    r"['\"]\./(?P<path>snippets/[\w-]+/inline\d+\.js)['\"](?P<end>;?)$",
    re.MULTILINE,
)
MODULE_DEPENDENCY = re.compile(r"(?m)^\s*(?:import\b(?!\s*\.)|export\s.*\bfrom\s*['\"])")


def encode(data):
    return base64.b64encode(data).decode("ascii")


def module_url(source):
    return f"data:text/javascript;base64,{encode(source.encode('utf-8'))}"


def license_text(site):
    files = [ROOT / name for name in ("NOTICE", "LICENSE-MIT", "LICENSE-APACHE", "ATTRIBUTION.md")]
    files.extend(sorted((ROOT / "assets/fonts").glob("OFL-*.txt")))
    files.extend(sorted(site.glob("OFL-*.txt")))
    if font_dir := os.environ.get("CRAFT_FONTS_DIR"):
        files.extend(sorted(Path(font_dir).glob("fonts/*/OFL.txt")))
    return html.escape("\n\n".join(file.read_text(encoding="utf-8") for file in files))


def inline_glue(site, glue):
    if "__wbg_init as default" not in glue or MODULE_DEPENDENCY.search(SNIPPET_IMPORT.sub("", glue)):
        raise ValueError("unexpected imports or initializer in wasm-bindgen glue")
    snippets = {}

    def inline_import(match):
        path = match["path"]
        if path not in snippets:
            source = (site / path).read_text(encoding="utf-8")
            if MODULE_DEPENDENCY.search(source):
                raise ValueError(f"unsupported wasm-bindgen snippet dependency: {path}")
            snippets[path] = module_url(source)
        return f"{match['binding']}'{snippets[path]}'{match['end']}"

    return SNIPPET_IMPORT.sub(inline_import, glue), snippets.keys()


def bundle(site):
    page = (site / "index.html").read_text(encoding="utf-8")
    modules = list(TRUNK_MODULE.finditer(page))
    if len(modules) != 1 or len(re.findall(r"<script\b", page, re.IGNORECASE)) != 1:
        raise ValueError("expected one WordCraft module initializer in the Trunk index.html")
    module = modules[0]
    name = module["name"]
    glue_name = f"{name}.js"
    wasm_name = f"{name}_bg.wasm"
    glue, snippets = inline_glue(site, (site / glue_name).read_text(encoding="utf-8"))
    embedded = {glue_name, wasm_name, *snippets}
    wasm = (site / wasm_name).read_bytes()
    if not wasm.startswith(b"\x00asm\x01\x00\x00\x00"):
        raise ValueError(f"{wasm_name} is not a WebAssembly module")

    def inline_link(match):
        tag = match[0]
        rel = re.search(r'\brel="([^"]+)"', tag)
        href = re.search(r'\bhref="\./([\w./-]+)"', tag)
        if rel and href:
            name = href[1]
            if rel[1] in ("preload", "modulepreload") and name in embedded:
                return ""
            if rel[1] == "icon" and re.fullmatch(r"wordcraft(?:-[a-f0-9]+)?\.ico", name):
                return f'<link rel="icon" href="data:image/x-icon;base64,{encode((site / name).read_bytes())}">'
        raise ValueError(f"unexpected link in Trunk index.html: {tag}")

    before = re.sub(r"<link\b[^>]*>", inline_link, page[:module.start()])
    after = re.sub(r"<link\b[^>]*>", inline_link, page[module.end():])
    payload = encode(gzip.compress(wasm, compresslevel=9, mtime=0))
    # Reuse Trunk's generated gzip loader even when the input build used an older Trunk.
    loader = Path(__file__).with_name("trunk-gzip-loader.js").read_text(encoding="utf-8")
    loader = loader.replace("'./wordcraft-web.js'", f"'{module_url(glue)}'")
    loader = loader.replace("'./wordcraft-web_bg.wasm'", f"'data:application/gzip;base64,{payload}'")
    return (
        f'{before}<script type="module">\n{loader}</script>\n'
        f'<template id="wordcraft_licenses"><pre>{license_text(site)}</pre></template>{after}'
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--from-dist", type=Path, metavar="DIR", help="reuse a built WordCraft Trunk directory")
    parser.add_argument(
        "-o", "--output", type=Path, default=ROOT / "dist/single-html/index.html",
        help="output HTML path (default: dist/single-html/index.html)",
    )
    args = parser.parse_args()
    try:
        if args.from_dist is not None:
            page = bundle(args.from_dist)
        else:
            with tempfile.TemporaryDirectory(prefix="wordcraft-trunk-") as temp:
                site = Path(temp) / "web"
                env = os.environ.copy()
                env.setdefault("CARGO_PROFILE_RELEASE_OPT_LEVEL", "z")
                env.setdefault("CARGO_PROFILE_RELEASE_LTO", "fat")
                if env.get("NO_COLOR") == "1":
                    env["NO_COLOR"] = "true"  # Trunk parses this as a boolean.
                subprocess.run(
                    ["trunk", "build", "--release", "--locked", "--dist", site],
                    cwd=WEB_APP, env=env, check=True,
                )
                page = bundle(site)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=args.output.parent) as temp:
            staged = Path(temp) / "index.html"
            staged.write_text(page, encoding="utf-8")
            staged.replace(args.output)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"error: {error}\n")
    print(f"Wrote {args.output} ({args.output.stat().st_size:,} bytes)")


if __name__ == "__main__":
    main()
