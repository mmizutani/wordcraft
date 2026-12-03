import base64
import gzip
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parent
WASM = b"\x00asm\x01\x00\x00\x00"
SNIPPET_PATH = "snippets/eframe-1234/inline0.js"
SNIPPET = "function egui_text_agent_activate(session) { session.active = true; }"
GLUE = f"""import {{ egui_text_agent_activate }} from './{SNIPPET_PATH}';
import * as import1 from "./{SNIPPET_PATH}"
async function __wbg_init() {{}}
export {{ __wbg_init as default }};
"""
INDEX = """<!DOCTYPE html>
<html lang="en"><head>
  <link rel="icon" href="./wordcraft-d4e5.ico">
  <script type="module">
    import init, * as bindings from './wordcraft-web-a1b2.js';
    const wasm = await init({ module_or_path: './wordcraft-web-a1b2_bg.wasm' });
    window.wasmBindings = bindings;
    dispatchEvent(new CustomEvent("TrunkApplicationStarted", {detail: {wasm}}));
  </script>
  <link rel="modulepreload" href="./wordcraft-web-a1b2.js" integrity="sha384-hash">
  <link rel="modulepreload" href="./snippets/eframe-1234/inline0.js">
  <link rel="preload" href="./wordcraft-web-a1b2_bg.wasm" as="fetch">
</head><body><canvas id="wordcraft_canvas"></canvas></body></html>
"""


class ExportHtmlTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.site = self.root / "Trunk output"
        self.site.mkdir()
        self.output = self.root / "standalone site" / "index.html"
        (self.site / "index.html").write_text(INDEX, encoding="utf-8")
        (self.site / "wordcraft-web-a1b2.js").write_text(GLUE, encoding="utf-8")
        (self.site / "wordcraft-web-a1b2_bg.wasm").write_bytes(WASM)
        (self.site / "wordcraft-d4e5.ico").write_bytes(b"icon")
        snippet = self.site / SNIPPET_PATH
        snippet.parent.mkdir(parents=True)
        snippet.write_text(f"export {SNIPPET}\n", encoding="utf-8")

    def export(self):
        return subprocess.run(
            [sys.executable, ROOT / "export-html.py", "--from-dist", self.site, "-o", self.output],
            cwd=self.root, capture_output=True, text=True,
        )

    def test_exports_one_page_with_the_original_wasm_and_icon(self):
        result = self.export()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(list(self.output.parent.iterdir()), [self.output])
        page = self.output.read_text(encoding="utf-8")
        payload, = re.findall(r'id="wordcraft_wasm">([A-Za-z0-9+/=]+)</script>', page)
        self.assertEqual(gzip.decompress(base64.b64decode(payload, validate=True)), WASM)
        self.assertIn("export { __wbg_init as default };", page)
        self.assertEqual(page.count(SNIPPET), 1)
        self.assertIn("const { egui_text_agent_activate } =", page)
        self.assertIn("const import1 =", page)
        self.assertIn('href="data:image/x-icon;base64,aWNvbg=="', page)
        self.assertIn('id="wordcraft_canvas"', page)
        self.assertIn("Apache License", page)
        self.assertNotIn("wordcraft-web-a1b2", page)
        self.assertNotIn(SNIPPET_PATH, page)
        self.assertNotIn("modulepreload", page)

    def test_missing_wasm_leaves_the_previous_export_intact(self):
        self.output.parent.mkdir()
        self.output.write_text("previous export", encoding="utf-8")
        (self.site / "wordcraft-web-a1b2_bg.wasm").unlink()
        result = self.export()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("wordcraft-web-a1b2_bg.wasm", result.stderr)
        self.assertEqual(self.output.read_text(encoding="utf-8"), "previous export")

    @unittest.skipUnless(shutil.which("rustc"), "Rust is required to test the web font build")
    def test_web_build_embeds_the_shared_japanese_document_and_interface_face(self):
        font_dir = self.root / "fonts"
        font_dir.mkdir()
        faces = (
            ("Shippori Mincho", "Regular", "mincho.ttf", "Jpan,Latn"),
            ("BIZ UDPGothic", "Regular", "gothic.ttf", "Jpan,Latn"),
            ("BIZ UDPGothic", "Bold", "gothic-bold.ttf", "Jpan,Latn"),
            ("Noto Sans Georgian", "Regular", "georgian.ttf", "Geor"),
        )
        lines = []
        for family, style, file, scripts in faces:
            path = font_dir / file
            path.touch()
            lines.append(f"{family} | {style} | fonts/{file} | {scripts}\n")
        (font_dir / "manifest.txt").write_text("".join(lines), encoding="utf-8")
        executable = self.root / "font-build"
        subprocess.run(
            ["rustc", "--edition=2024", ROOT.parents[1] / "crates/fonts/build.rs", "-o", executable],
            check=True,
        )
        env = dict(os.environ, CARGO_CFG_TARGET_ARCH="wasm32", CRAFT_FONTS_DIR=str(self.root),
                   CRAFT_FONTS_REQUIRED="1", OUT_DIR=str(self.root))
        result = subprocess.run([executable], env=env, capture_output=True, text=True, check=True)
        self.assertNotIn("cargo::error", result.stdout)
        generated = (self.root / "craft_fonts.rs").read_text(encoding="utf-8")
        self.assertIn('family: "BIZ UDPGothic", style: "Regular", scripts: &["Jpan", "Latn"]', generated)
        self.assertIn('family: "Noto Sans Georgian"', generated)
        self.assertNotIn("gothic-bold.ttf", generated)
        self.assertNotIn("mincho.ttf", generated)


if __name__ == "__main__":
    unittest.main()
