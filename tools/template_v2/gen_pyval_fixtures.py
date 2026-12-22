"""Pydantic validation fixtures for the Template V2 LLM output models.

    cd <upstream>/servers/fastapi && <venv>/bin/python -I \
        <repo>/tools/template_v2/gen_pyval_fixtures.py > <repo>/crates/presenton-server/tests/fixtures/template_v2_pyval.json

Each case: {"model", "input", "errors"} (errors == json.loads(json.dumps(
exc.errors(include_input=False), default=str))) or {"model", "input",
"dump"} (model_dump(mode="json")).
"""
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from pydantic import ValidationError  # noqa: E402

from templates.v2 import theme  # noqa: E402
from templates.v2.models import layouts as L  # noqa: E402

MODELS = {
    "SemanticSlideManifest": L.SemanticSlideManifest,
    "SimilarComponentsList": L.SimilarComponentsList,
    "ThemeRoleSelection": theme.ThemeRoleSelection,
    "FlexibleSlidePlan": L.FlexibleSlidePlan,
    "TextCapacityPlan": L.TextCapacityPlan,
    "VisualDataReplacementPlan": L.VisualDataReplacementPlan,
}

good_manifest = {
    "id": "title_slide",
    "description": "A title slide with a subtitle.",
    "components": [
        {"id": "heading", "description": "Heading block text", "element_indices": [0, 1]},
    ],
    "annotations": [
        {"path": "elements.0", "name": "title", "decorative": False},
        {"path": "elements.1", "name": "subtitle", "decorative": False, "is_icon": None},
    ],
}

cases = [
    ("SemanticSlideManifest", good_manifest),
    ("SemanticSlideManifest", {}),
    ("SemanticSlideManifest", []),
    ("SemanticSlideManifest", "x"),
    ("SemanticSlideManifest", {**good_manifest, "extra": 1, "zzz": 2}),
    ("SemanticSlideManifest", {**good_manifest, "id": "Bad Id", "description": "short"}),
    ("SemanticSlideManifest", {**good_manifest, "id": "", "description": "x" * 301}),
    ("SemanticSlideManifest", {**good_manifest, "id": 5, "description": None}),
    ("SemanticSlideManifest", {**good_manifest, "components": []}),
    ("SemanticSlideManifest", {**good_manifest, "components": {}}),
    ("SemanticSlideManifest", {**good_manifest, "components": [1, "a", None]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": []}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": ["1", 2.0, 2.5, True, None, "x", " 3 "]}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": [1, 1]}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": [-1]}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": [0, 1], "repeated_items": [[0]]}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": [0, 1], "repeated_items": [[0], []]}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": [0, 1], "repeated_items": [[0], [2]]}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": [0, 1], "repeated_items": [[0], [1]]}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": [0, 1], "repeated_items": "x"}]}),
    ("SemanticSlideManifest", {**good_manifest, "components": [{"id": "a", "description": "0123456789", "element_indices": [0]}, {"id": "a", "description": "0123456789", "element_indices": [1]}]}),
    ("SemanticSlideManifest", {**good_manifest, "annotations": [{"path": "elements.0", "name": "t", "decorative": False}, {"path": "elements.0", "name": "u", "decorative": True}]}),
    ("SemanticSlideManifest", {**good_manifest, "annotations": [{"path": "Path market", "name": "Name", "decorative": "yes", "is_icon": "no", "color": "red", "icon_type": "heavy", "x": 1}]}),
    ("SemanticSlideManifest", {**good_manifest, "annotations": [{"path": "elements.0", "name": "t", "decorative": 2, "is_icon": 1, "color": "#ABCDEF", "icon_type": "bold"}]}),
    ("SemanticSlideManifest", {**good_manifest, "annotations": [{"path": "elements.0", "name": "t", "decorative": "off", "is_icon": 0.0, "color": None, "icon_type": None}]}),
    ("SemanticSlideManifest", {**good_manifest, "annotations": [{"path": "elements.0", "name": "t", "decorative": 1.5}]}),
    ("SemanticSlideManifest", {**good_manifest, "annotations": [{"path": "e" * 300, "name": "t" * 81, "decorative": None}]}),
    ("SemanticSlideManifest", {**good_manifest, "annotations": None}),
    ("SemanticSlideManifest", {"id": "id_1_0", "description": "Description", "components": [{"id": "id_4_0", "description": "Description", "element_indices": [0, 1, 2]}], "annotations": [{"path": "Path market", "name": "Name", "decorative": False}]}),
    ("ThemeRoleSelection", {"primary": "c0", "background": "c0", "card": "c0", "stroke": "c0", "background_text": "c0", "primary_text": "c0", "graph_colors": ["c0"]}),
    ("ThemeRoleSelection", {"primary": "c0", "background": "c0", "card": "c0", "stroke": "c0", "background_text": "c0", "primary_text": "c0", "graph_colors": [], "text_font": 3}),
    ("ThemeRoleSelection", {"primary": "c0", "graph_colors": ["c"] * 11, "zz": 1}),
    ("ThemeRoleSelection", {"primary": "Primary market", "background": "Background", "card": "Card", "stroke": "Stroke", "background_text": "Background Text", "primary_text": "Primary Text", "graph_colors": ["Graph Colors market"], "text_font": "Text Font"}),
    ("SimilarComponentsList", {"similar_components": [{"indices": [0]}, {"indices": [1, 2]}]}),
    ("SimilarComponentsList", {"similar_components": [{"indices": []}, {"indices": [1, 1]}, {"indices": [-1]}, {}]}),
    ("SimilarComponentsList", {"similar_components": None}),
    ("TextCapacityPlan", {"adjustments": []}),
    ("TextCapacityPlan", {"adjustments": [{"path": "elements.0", "left_characters": 0, "right_characters": 0, "top_lines": 0, "bottom_lines": 0, "horizontal_alignment": "preserve", "vertical_alignment": "preserve"}]}),
    ("TextCapacityPlan", {"adjustments": [{"path": "elements.0", "left_characters": 201, "right_characters": -1, "top_lines": 13, "bottom_lines": 1.5, "horizontal_alignment": "x", "vertical_alignment": "middle"}]}),
    ("TextCapacityPlan", {"adjustments": [{"path": "elements.0", "expand": ["left", "top"], "max_lines": 3}]}),
    ("TextCapacityPlan", {"adjustments": [{"path": "elements.0", "left_characters": 1, "right_characters": 0, "top_lines": 0, "bottom_lines": 0, "horizontal_alignment": "left", "vertical_alignment": "top"}, {"path": "elements.0", "left_characters": 1, "right_characters": 0, "top_lines": 0, "bottom_lines": 0, "horizontal_alignment": "left", "vertical_alignment": "top"}]}),
    ("FlexibleSlidePlan", {"regions": []}),
    ("FlexibleSlidePlan", {"regions": [{"component_id": "a", "root_flow_id": "r", "flows": [{"id": "r", "name": "row", "mode": "row", "items": [{"indices": [0], "flow_id": None}, {"indices": [1]}]}]}]}),
    ("FlexibleSlidePlan", {"regions": [{"component_id": "a", "root_flow_id": "q", "flows": [{"id": "r", "name": "row", "mode": "zig", "items": [{"indices": [0], "flow_id": "x"}]}]}]}),
    ("FlexibleSlidePlan", {"regions": [{"component_id": "a", "root_flow_id": "q", "flows": [{"id": "r", "name": "row", "mode": "row", "items": [{"indices": [0]}, {"flow_id": "x"}]}, {"id": "r", "name": "row", "mode": "row", "items": [{"indices": []}, {}]}]}]}),
    ("VisualDataReplacementPlan", {"replacements": []}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "nope"}]}),
    ("VisualDataReplacementPlan", {"replacements": [{}]}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "text-list", "path": "elements.0", "marker": "none", "font": None, "gap": 1, "marker_gap": 2, "items": ["a"]}]}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "text-list", "path": "elements.0", "marker": "bullet", "font": {"size": 12}, "gap": 1, "marker_gap": 2, "items": ["a", ""]}]}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "chart", "path": "elements.0", "position": {"x": 1, "y": 2}, "size": {"width": 3, "height": 4}, "chart_type": "bar", "title": None, "title_color": None, "legend_color": None, "text_color": None, "colors": ["#000000"], "x_axis": True, "y_axis": True, "x_axis_title": None, "y_axis_title": None, "axis_color": None, "categories": ["a", "b"], "series": [{"name": "s", "values": [1, 2]}], "data_labels": None, "legend": False, "x_axis_grid": False, "y_axis_grid": False, "grid_color": None, "source": None}]}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "chart", "path": "elements.0", "position": {"x": 1, "y": 2}, "size": {"width": 3, "height": 4}, "chart_type": "pie", "colors": [], "categories": ["a"], "series": [{"name": "s", "values": [1, 2]}]}]}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "infographic", "path": "elements.0", "position": {"x": 1, "y": 2}, "size": {"width": 3, "height": 4}, "data": {"type": "metric", "variant": "gauge", "min_value": 0, "max_value": 10, "value": 5}, "colors": ["#000000", "#111111"], "text_color": None}]}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "infographic", "path": "elements.0", "position": {"x": 1, "y": 2}, "size": {"width": 3, "height": 4}, "data": {"type": "collection", "variant": "timeline", "items": [{"heading": "a", "icon": "x"}, {"icon": {"url": "u"}}, {}]}, "colors": ["#000000", "#111111"], "text_color": "#000000"}]}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "infographic", "path": "elements.0", "position": {"x": 1, "y": 2}, "size": {"width": 3, "height": 4}, "data": {"type": "zzz"}, "colors": ["#000000"], "text_color": "#000000"}]}),
    ("VisualDataReplacementPlan", {"replacements": [{"kind": "table", "path": "elements.0", "position": {"x": 1, "y": 2}, "size": {"width": 3, "height": 4}, "columns": [{"text": "a", "color": None, "font": None, "alignment": None}], "rows": [[{"text": "b", "color": {"color": "#fff"}, "font": None, "alignment": "left"}]]}]}),
]

out = []
for model_name, value in cases:
    model = MODELS[model_name]
    try:
        validated = model.model_validate(value)
        out.append({"model": model_name, "input": value, "dump": validated.model_dump(mode="json")})
    except ValidationError as exc:
        out.append({"model": model_name, "input": value, "errors": json.loads(json.dumps(exc.errors(include_input=False), default=str))})
print(json.dumps(out, indent=1, ensure_ascii=False))
