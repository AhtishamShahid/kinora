"""Export the chat tool input models (services/chat/schemas.py) as a compact
spec the Rust validator interprets (crates/presenton-server/src/chat/data/
input_models.json), plus validation fixtures: str(ValidationError) or the
validated model_dump for a set of argument cases (validation_cases.json).

Run from servers/fastapi of the upstream checkout:
  python tools/chat/dump_input_models.py <data_dir> <cases_out>
"""
import inspect
import json
import os
import sys
import types
import typing
from typing import Any, Literal, Union

sys.path.insert(0, os.getcwd())

from pydantic import BaseModel  # noqa: E402
from pydantic_core import PydanticUndefined  # noqa: E402

from services.chat import schemas  # noqa: E402


def type_spec(tp):
    origin = typing.get_origin(tp)
    args = typing.get_args(tp)
    if tp is Any:
        return {"k": "any"}
    if tp is type(None):
        return {"k": "none"}
    if tp is str:
        return {"k": "str"}
    if tp is bool:
        return {"k": "bool"}
    if tp is int:
        return {"k": "int"}
    if tp is float:
        return {"k": "float"}
    if origin is Literal:
        return {"k": "literal", "values": list(args)}
    if origin in (Union, types.UnionType):
        return {"k": "union", "choices": [type_spec(a) for a in args]}
    if origin is list:
        return {"k": "list", "item": type_spec(args[0])}
    if origin is dict:
        return {"k": "dict"}
    if inspect.isclass(tp) and issubclass(tp, BaseModel):
        return {"k": "model", "name": tp.__name__}
    raise TypeError(f"unsupported type {tp!r}")


def constraints(field):
    out = {}
    for m in field.metadata:
        for key in ("min_length", "max_length", "ge", "le", "gt", "lt"):
            v = getattr(m, key, None)
            if v is not None:
                out[key] = v
    return out


def model_spec(cls):
    fields = []
    for name, f in cls.model_fields.items():
        entry = {
            "name": name,
            "alias": f.alias,
            "required": f.is_required(),
            "type": type_spec(f.annotation),
            "constraints": constraints(f),
        }
        if not f.is_required():
            entry["default"] = None if f.default is PydanticUndefined else f.default
        fields.append(entry)
    cfg = cls.model_config
    return {
        "openai_fill": issubclass(cls, schemas.OpenAIStrictSchemaModel),
        "populate_by_name": bool(cfg.get("populate_by_name") or cfg.get("validate_by_name")),
        "extra": cfg.get("extra"),
        "strict": bool(cfg.get("strict")),
        "fields": fields,
    }


def all_models():
    out = {}
    for name, obj in vars(schemas).items():
        if inspect.isclass(obj) and issubclass(obj, BaseModel) and obj.__module__ == schemas.__name__:
            out[name] = obj
    return out


CASES = [
    ("SearchSlidesInput", {"query": "growth"}),
    ("SearchSlidesInput", {"query": "growth", "limit": 3}),
    ("SearchSlidesInput", {"query": "g" * 300, "limit": "x", "zz": [1, 2, {"a": "b" * 80}]}),
    ("SearchSlidesInput", {"query": "", "limit": 0}),
    ("SearchSlidesInput", {"query": "x", "limit": 11}),
    ("SearchSlidesInput", {"query": None, "limit": None}),
    ("GetSlideAtIndexInput", {"index": 0}),
    ("GetSlideAtIndexInput", {"index": 0, "includeFullContent": False}),
    ("GetSlideAtIndexInput", {"index": 0, "include_full_content": True, "element_path": "components[0]"}),
    ("GetSlideAtIndexInput", {"index": 0, "includeFullContent": False, "elementPath": "a", "componentId": "b"}),
    ("GetSlideAtIndexInput", {"index": True, "includeFullContent": 1}),
    ("GetSlideAtIndexInput", {"index": 1.0, "includeFullContent": "true"}),
    ("GetSlideAtIndexInput", {"index": 2000, "includeFullContent": False, "elementLimit": 0, "elementOffset": -1}),
    ("GetSlideAtIndexInput", {"index": 0, "includeFullContent": False, "elementPath": ""}),
    ("GetSlideAtIndexInput", "notadict"),
    ("GetSmartPresentationContextInput", {}),
    ("GetSmartPresentationContextInput", {"includeSlideHtml": True, "maxHtmlCharsPerSlide": 100}),
    ("GetSmartPresentationContextInput", {"include_slide_html": True, "max_html_chars_per_slide": 99999}),
    ("DeleteSlideInput", {"index": 1}),
    ("DeleteSlideInput", {"index": -1}),
    ("DeleteSlideInput", {}),
    ("NoArgsInput", {}),
    ("NoArgsInput", {"x": 1}),
    ("GenerateAssetsInput", {"assets": [{"kind": "x", "prompt": ""}]}),
    ("GenerateAssetsInput", {"assets": []}),
    ("GenerateAssetsInput", {"assets": [{"kind": "image", "prompt": "cat"}, "bad"]}),
    ("SaveSlideInput", {"content": "[1]", "layoutId": "x", "index": 0, "replaceOldSlideAtIndex": False}),
    ("SaveSlideInput", {"content": "{bad", "layoutId": "x", "index": 0, "replaceOldSlideAtIndex": False}),
    ("SaveSlideInput", {"content": "{'a': 1}", "layoutId": "x", "index": 0, "replaceOldSlideAtIndex": False}),
    ("SaveSmartSlideInput", {"html": "<section></section>", "index": 0, "replaceOldSlideAtIndex": True}),
    ("AddOutlineInput", {"content": "# Hi"}),
    ("AddOutlineInput", {"content": "# Hi", "index": 2}),
    ("ReadSourceDocumentsInput", {}),
    ("ReadSourceDocumentsInput", {"maxChars": 500}),
    ("GetAvailableBlocksInput", {"elementType": "chart"}),
    ("GetAvailableInfographicsInput", {"infographicType": "nope"}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "components[0].elements[0]", "text": "Hi", "fontSize": 20, "fontColor": "#fff", "textAlign": "center", "backgroundColor": "#000"}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "p", "chartType": "bar", "categories": ["a", "b"], "series": [{"name": "s", "data": [1, 2]}]}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "p", "position": {"x": 1, "y": 2}, "size": {"width": 3, "height": 4}}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "p", "table": {"rows": [["a", 1, 2.5, True, None, {"text": "t"}]]}}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "p", "table": {"columns": ["a"], "rows": [[[1]]]}}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "p", "tableCell": {"section": "rows", "columnIndex": 0, "text": "x"}}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "p", "infographic": {"data": {"a": 1}, "colors": ["a"]}}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "p", "vector": {"points": [{"x": 0, "y": 0}, {"x": 1, "y": 1}], "curve": {"type": "smooth"}}}),
    ("UpdateSlideElementInput", {"index": 0, "elementPath": "p", "font": {"fontFamily": "Inter", "size": 0}}),
    ("AddInfographicInput", {"infographicType": "funnel", "target": "existing_slide", "data": {}}),
    ("AddInfographicInput", {"infographicType": "funnel", "target": "new_slide", "data": {}, "componentId": "x", "position": {"x": 1, "y": 2}}),
    ("UpdateComponentInput", {"index": 0, "componentId": "c", "action": "move", "position": {"x": 10, "y": 20}}),
    ("UpdateComponentInput", {"index": 0, "componentId": "c", "action": "fly"}),
    ("AddSlideComponentInput", {"index": 0, "component": "{}"}),
    ("AddElementInput", {"index": 0, "element": "{\"type\": \"text\"}", "componentId": None}),
    ("MoveOutlineInput", {"fromIndex": 0, "to_index": 1}),
]


def run_cases():
    models = all_models()
    out = []
    for name, args in CASES:
        cls = models[name]
        try:
            inst = cls(**args) if isinstance(args, dict) else cls.model_validate(args)
            out.append({"model": name, "args": args, "ok": True, "dump": inst.model_dump()})
        except Exception as exc:  # noqa: BLE001
            out.append({"model": name, "args": args, "ok": False, "error": str(exc)})
    return out


if __name__ == "__main__":
    data_dir, cases_out = sys.argv[1], sys.argv[2]
    spec = {name: model_spec(cls) for name, cls in all_models().items()}
    with open(os.path.join(data_dir, "input_models.json"), "w") as f:
        json.dump(spec, f, ensure_ascii=False, indent=1)
        f.write("\n")
    with open(cases_out, "w") as f:
        json.dump(run_cases(), f, ensure_ascii=False, indent=1)
        f.write("\n")
