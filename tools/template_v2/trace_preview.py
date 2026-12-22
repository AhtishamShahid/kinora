"""Run upstream's template slide preview handler and record the export
runner tasks it starts (the payloads and responses), for comparing the Rust
port's runner input.

    cd <upstream>/servers/fastapi && APP_DATA_DIRECTORY=... TEMP_DIRECTORY=... \
      EXPORT_PACKAGE_ROOT=<upstream>/presentation-export PUPPETEER_EXECUTABLE_PATH=... \
      <venv>/bin/python -I <repo>/tools/template_v2/trace_preview.py <out-dir> <deck.pptx> \
      [--font <file> <original name>]... [--google <original> <replacement> <url>]...
"""
import asyncio
import io
import json
import os
import shutil
import sys

sys.path.insert(0, os.getcwd())

from fastapi import UploadFile  # noqa: E402

from services.database import create_db_and_tables  # noqa: E402
from services.export_task_service import EXPORT_TASK_SERVICE  # noqa: E402
from templates.preview import upload_fonts_and_slides_preview_handler  # noqa: E402

out_dir, deck = sys.argv[1], sys.argv[2]
args = sys.argv[3:]
fonts, names, g_orig, g_repl, g_urls = [], [], [], [], []
while args:
    if args[0] == "--font":
        fonts.append(args[1]); names.append(args[2]); args = args[3:]
    elif args[0] == "--google":
        g_orig.append(args[1]); g_repl.append(args[2]); g_urls.append(args[3]); args = args[4:]
    else:
        raise SystemExit(f"bad arg {args[0]}")

os.makedirs(out_dir, exist_ok=True)
original = EXPORT_TASK_SERVICE._run_task_locked
counter = [0]


async def traced(payload, detail):
    counter[0] += 1
    with open(os.path.join(out_dir, f"task{counter[0]}.json"), "w") as f:
        json.dump(payload, f)
    result = await original(payload, detail)
    with open(os.path.join(out_dir, f"task{counter[0]}.response.json"), "w") as f:
        json.dump(result, f)
    return result


EXPORT_TASK_SERVICE._run_task_locked = traced


def upload(path, name=None):
    with open(path, "rb") as f:
        data = f.read()
    return UploadFile(file=io.BytesIO(data), filename=name or os.path.basename(path), size=len(data))


async def main():
    await create_db_and_tables()
    result = await upload_fonts_and_slides_preview_handler(
        pptx_file=upload(deck),
        font_files=[upload(f) for f in fonts] or None,
        original_font_names=names or None,
        google_font_original_names=g_orig or None,
        google_font_replacement_names=g_repl or None,
        google_font_names=g_repl or None,
        google_font_urls=g_urls or None,
    )
    dump = result.model_dump(mode="json")
    with open(os.path.join(out_dir, "result.json"), "w") as f:
        json.dump(dump, f, indent=2)
    for i, url in enumerate(dump["slide_image_urls"], 1):
        rel = url.split("/app_data/", 1)[1]
        shutil.copy(os.path.join(os.environ["APP_DATA_DIRECTORY"], rel), os.path.join(out_dir, f"slide_{i}.png"))
    print(json.dumps(dump, indent=2))


asyncio.run(main())
