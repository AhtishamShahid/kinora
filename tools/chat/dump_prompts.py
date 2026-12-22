"""Write the chat system prompts (services/chat/prompts.py) as text files with
`{MAX_NUMBER_OF_SLIDES}` / `{MAX_OUTLINE_CONTENT_WORDS}` placeholders.

Run from servers/fastapi of the upstream checkout:
  python tools/chat/dump_prompts.py <data_dir>
"""
import os
import sys

sys.path.insert(0, os.getcwd())

import importlib.util  # noqa: E402
import types  # noqa: E402

# prompts.py only reads two constants: stub them with sentinels.
_stub = types.ModuleType("constants.presentation")
_stub.MAX_NUMBER_OF_SLIDES = "\x00SLIDES\x00"
_stub.MAX_OUTLINE_CONTENT_WORDS = "\x00WORDS\x00"
sys.modules["constants"] = types.ModuleType("constants")
sys.modules["constants.presentation"] = _stub
_spec = importlib.util.spec_from_file_location("chat_prompts", os.path.join(os.getcwd(), "services/chat/prompts.py"))
prompts = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(prompts)


def render(text):
    return text.replace("\x00SLIDES\x00", "{MAX_NUMBER_OF_SLIDES}").replace("\x00WORDS\x00", "{MAX_OUTLINE_CONTENT_WORDS}")


if __name__ == "__main__":
    out = sys.argv[1]
    for name, attr in (("prompt_standard.txt", "CHAT_AI_ASSISTANT_SYSTEM_PROMPT"), ("prompt_smart.txt", "SMART_CHAT_AI_ASSISTANT_SYSTEM_PROMPT")):
        with open(os.path.join(out, name), "w") as f:
            f.write(render(getattr(prompts, attr)))
