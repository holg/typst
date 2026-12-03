#!/bin/sh
# Downloads PaddleOCR models and converts them to ONNX into pdf2typst/models.
#
#   ./fetch-models.sh [tiny|small]        (default: tiny)
#
# Needs Python 3.12 and uv; everything is installed into a throwaway venv.
set -e
variant="${1:-tiny}"
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
uv venv -q --python 3.12 "$work/venv"
VIRTUAL_ENV="$work/venv" uv pip install -q paddlepaddle paddleocr "paddle2onnx==2.0.2rc3" pyyaml
"$work/venv/bin/python" -I - "$variant" "$here/pdf2typst/models" <<'PY'
import os, sys, subprocess, yaml
from paddlex import create_model
variant, out = sys.argv[1], sys.argv[2]
home = os.path.expanduser("~/.paddlex/official_models")
for kind in ("det", "rec"):
    name = f"PP-OCRv6_{variant}_{kind}"
    create_model(name)  # downloads into ~/.paddlex/official_models
    subprocess.run([os.path.join(os.path.dirname(sys.executable), "paddle2onnx"),
        "--model_dir", f"{home}/{name}", "--model_filename", "inference.json",
        "--params_filename", "inference.pdiparams", "--save_file", f"{out}/{kind}.onnx",
        "--opset_version", "17"], check=True)
cfg = yaml.safe_load(open(f"{home}/PP-OCRv6_{variant}_rec/inference.yml"))
open(f"{out}/dict.txt", "w").write("\n".join(cfg["PostProcess"]["character_dict"]) + "\n")
print("models written to", out)
PY
rm -rf "$work"
