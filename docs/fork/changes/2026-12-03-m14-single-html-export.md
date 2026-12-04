# WordCraft exports as one HTML file with Japanese font coverage

The standalone export bundles the editor, generated browser glue, compressed WebAssembly, and licence notices into one HTML file. It runs from disk or static hosting. The fork’s GitHub Pages build publishes it at `/single-html/` alongside the regular web editor.

Web builds with the release font checkout embed BIZ UDPGothic Regular. The document and interface share its bytes, so Japanese text and file names have a fallback in browsers without local font access. Japanese DOCX text and filenames travel through the existing Unicode file interfaces.

Chromium verified offline editing and a DOCX download and reopen on the public Pages build. The signed-in private ChatGPT Site rendered Japanese text and accepted edits. The browser file chooser limited live DOCX round-trip verification on the private URL, so the private archive’s HTML was also tested locally.
