"""Generate the Template V2 assets the Rust port embeds.

Run from the upstream FastAPI directory with the old stack's venv:

    cd <upstream>/servers/fastapi && <venv>/bin/python -I \
        <repo>/tools/template_v2/gen_assets.py <repo>/crates/presenton-server/src/template_v2/assets

Writes:
  llm_schemas.json  JSON schemas sent to the LLM and used for validation
                    (pydantic `model_json_schema()` output, key order kept).
  prompts.json      the system prompt constants, verbatim.
"""
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from templates.v2 import certified_generation as cg  # noqa: E402
from templates.v2 import generation as gen  # noqa: E402
from templates.v2 import theme  # noqa: E402
from templates.v2.models import layouts as L  # noqa: E402

out = sys.argv[1]

schemas = {
    # validation schemas (pydantic models)
    "SemanticSlideManifest": L.SemanticSlideManifest.model_json_schema(),
    "SimilarComponentsList": L.SimilarComponentsList.model_json_schema(),
    "ThemeRoleSelection": theme.ThemeRoleSelection.model_json_schema(),
    "FlexibleSlidePlan": L.FlexibleSlidePlan.model_json_schema(),
    "TextCapacityPlan": L.TextCapacityPlan.model_json_schema(),
    "VisualDataReplacementPlan": L.VisualDataReplacementPlan.model_json_schema(),
    "SlideLayout": L.SlideLayout.model_json_schema(),
    # LLM-facing variants
    "llm:SlideLayout": L.slide_layout_llm_json_schema(),
    "llm:FlexibleSlidePlan": L.flexible_slide_plan_llm_json_schema(),
    "llm:VisualDataReplacementPlanGemini": L.visual_data_replacement_plan_llm_json_schema(),
}
with open(os.path.join(out, "llm_schemas.json"), "w", encoding="utf-8") as f:
    json.dump(schemas, f, ensure_ascii=False, separators=(",", ":"))
    f.write("\n")

prompts = {
    "GENERATE_SLIDE_LAYOUT_SYSTEM_PROMPT": cg.GENERATE_SLIDE_LAYOUT_SYSTEM_PROMPT,
    "DETECT_VISUAL_DATA_REGIONS_SYSTEM_PROMPT": cg.DETECT_VISUAL_DATA_REGIONS_SYSTEM_PROMPT,
    "GEMINI_VISUAL_DATA_TABLE_ENCODING_PROMPT": cg.GEMINI_VISUAL_DATA_TABLE_ENCODING_PROMPT,
    "GENERATE_FLEXIBLE_REGIONS_SYSTEM_PROMPT": cg.GENERATE_FLEXIBLE_REGIONS_SYSTEM_PROMPT,
    "GENERATE_TEXT_CAPACITY_SYSTEM_PROMPT": cg.GENERATE_TEXT_CAPACITY_SYSTEM_PROMPT,
    "CLUSTER_SIMILAR_COMPONENTS_SYSTEM_PROMPT": cg.CLUSTER_SIMILAR_COMPONENTS_SYSTEM_PROMPT,
    "GENERATE_PROMPTED_TEMPLATE_LAYOUT_SYSTEM_PROMPT": gen.GENERATE_PROMPTED_TEMPLATE_LAYOUT_SYSTEM_PROMPT,
    "THEME_ROLE_SYSTEM_PROMPT": theme.THEME_ROLE_SYSTEM_PROMPT,
}
with open(os.path.join(out, "prompts.json"), "w", encoding="utf-8") as f:
    json.dump(prompts, f, ensure_ascii=False, indent=1)
    f.write("\n")
