# Sphinx configuration of the newspaper documentation site.
import pathlib
import re

root = pathlib.Path(__file__).resolve().parent.parent
cargo = (root / "Cargo.toml").read_text()
release = re.search(r'^version = "([^"]+)"', cargo, re.M).group(1)
version = release

project = "newspaper"
author = "Rangertaha"
copyright = "2026, Rangertaha"

extensions = ["myst_parser", "sphinx_copybutton"]
myst_enable_extensions = ["colon_fence", "deflist"]
myst_heading_anchors = 3
source_suffix = {".md": "markdown"}
exclude_patterns = ["_build", "requirements.txt"]

html_theme = "furo"
html_title = f"newspaper {release}"
html_static_path = ["_static"]
html_theme_options = {
    "source_repository": "https://github.com/rangertaha/newspaper-rs",
    "source_branch": "main",
    "source_directory": "docs/",
}
copybutton_prompt_text = r"\$ "
copybutton_prompt_is_regexp = True
