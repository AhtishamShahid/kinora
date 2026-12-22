"""Write turns.json and script.json: one chat turn per marker, each replying
with a batch of edit-tool calls and then a closing text."""
import json
from pathlib import Path

HERE = Path(__file__).parent
J = lambda v: json.dumps(v)  # noqa: E731
CHART_BLOCK = "layout:title_description_chart_cards:large_chart_card"
TABLE_BLOCK = "layout:title_table_description:comparison_table_card"
CARD = {"type": "vector", "shape": "polygon", "closed": True,
        "points": [{"x": 0, "y": 0}, {"x": 768, "y": 0}, {"x": 768, "y": 496}, {"x": 0, "y": 496}],
        "fill": {"color": "#FFFFFF"}}
CHART_COMPONENT = {"id": "large_chart_card", "position": {"x": 80, "y": 192}, "elements": [
    CARD, {"type": "chart", "position": {"x": 17, "y": 17}, "size": {"width": 734, "height": 460},
           "chart_type": "bar", "colors": ["#3B82F6", "#EF4444"], "name": "primary_bar_chart"}]}
TABLE_COMPONENT = {"id": "comparison_table_card", "position": {"x": 192, "y": 242}, "elements": [
    CARD, {"type": "table", "position": {"x": 1, "y": 1}, "size": {"width": 894, "height": 284},
           "name": "comparison_matrix_table"}]}
PARAGRAPH = ("Coffee grows in a belt around the equator, where altitude, rainfall and volcanic soil "
             "shape the flavour of every harvest.")
SLIDE_CONTENT = {
    "left_visual_card": {"main_visual_image": {"image_prompt": "Steam rising from coffee"}},
    "right_text_stack": {"primary_heading": "Bean origins", "supporting_paragraph": PARAGRAPH},
    "__speaker_note__": "Talk about origins.",
}
SMART = ('<section data-slide-type="content" data-slide-title="{t}" class="relative h-[720px] w-[1280px] '
         'overflow-hidden bg-slate-900 text-white"><div class="flex h-full w-full min-w-0 flex-col gap-6 p-16">'
         '<h2 class="text-[43px] font-bold break-words">{t}</h2><p class="text-[24px] break-words">{b}</p></div></section>')

turns = [
    ("EDIT_READ show the reusable chart and table blocks", [
        ("getAvailableBlocks", {"elementType": "chart"}),
        ("getContentSchemaFromLayoutId", {"layoutId": "title_description_image"}),
        ("getAvailableInfographics", {"query": "funnel"}),
        ("getAvailableInfographics", {"infographicType": "gauge"}),
        ("getAvailableInfographics", {"query": "zzz-nothing"}),
    ]),
    ("EDIT_TEXT rewrite the title", [
        ("updateElement", {"index": 0, "elementPath": "components[2].elements[0]", "text": "Coffee Trends 2026"}),
        ("updateElement", {"index": 0, "elementPath": "components[2].elements[2]", "text": "Growth **everywhere**",
                           "font": {"size": 22, "bold": True, "color": "#333333"}, "alignment": {"horizontal": "center"}}),
        ("updateElement", {"index": 0, "elementPath": "components[1].elements[0]", "fill": {"color": "#FF0000", "opacity": 0.5},
                           "stroke": {"width": 2}, "position": {"x": 10, "y": 12}, "size": {"width": 300, "height": 200}}),
        ("updateElement", {"index": 0, "elementPath": "components[2].elements[0]",
                           "element": "{\"opacity\": 0.8, \"font\": {\"italic\": true}}"}),
        ("updateElement", {"index": 0, "elementPath": "components[9].elements[0]", "text": "x"}),
        ("updateElement", {"index": 0, "elementPath": "components[2].elements[0]"}),
        ("updateElement", {"index": 0, "elementPath": "components[1].elements[0]", "vector": {"shape": "ellipse"}}),
        ("updateElement", {"index": 0, "elementPath": "components[1].elements[0]", "text": "bad"}),
        ("updateElement", {"index": 7, "elementPath": "components[0].elements[0]", "text": "x"}),
        ("updateElement", {"index": 0, "elementPath": "components[2].elements[0]", "color": "#123456", "opacity": 0.9}),
    ]),
    ("EDIT_IMAGE swap the pictures", [
        ("generateAssets", {"assets": [{"kind": "image", "prompt": "latte art"}, {"kind": "icon", "prompt": "coffee"}]}),
        ("updateElement", {"index": 0, "elementPath": "components[1].elements[1]", "text": "latte art closeup"}),
        ("updateElement", {"index": 2, "elementPath": "components[0].elements[2]", "text": "/static/images/placeholder.jpg"}),
        ("updateElement", {"index": 1, "elementPath": "components[2].elements[0].children[0].children[1]", "text": "coffee bean"}),
        ("updateElement", {"index": 0, "elementPath": "components[1].elements[1]"}),
        ("addElement", {"index": 0, "element": J({"type": "image", "position": {"x": 900, "y": 40},
                                                  "size": {"width": 120, "height": 120}})}),
    ]),
    ("EDIT_COMPONENTS rearrange slide three", [
        ("updateComponent", {"index": 2, "componentId": "headline_area", "position": {"x": 90, "y": 40}}),
        ("updateComponent", {"index": 2, "componentId": "left_visual_card", "size": {"width": 400, "height": 300}}),
        ("updateComponent", {"index": 2, "componentId": "headline_area", "action": "duplicate"}),
        ("updateComponent", {"index": 2, "componentId": "headline_area", "action": "bringToFront"}),
        ("updateComponent", {"index": 2, "componentId": "slide_background", "action": "sendToBack"}),
        ("updateComponent", {"index": 2, "componentId": "headline_area", "action": "group",
                             "componentIds": ["headline_area_copy"]}),
        ("updateComponent", {"index": 2, "componentId": "headline_area", "action": "group",
                             "componentIds": ["headline_area", "headline_area_copy"]}),
        ("updateComponent", {"index": 2, "componentId": "headline_area", "action": "group",
                             "componentIds": ["headline_area", "ghost"]}),
        ("updateComponent", {"index": 2, "componentId": "right_content_column", "action": "ungroup"}),
        ("updateComponent", {"index": 2, "componentId": "nope", "position": {"x": 1, "y": 1}}),
        ("updateComponent", {"index": 2, "componentId": "left_visual_card"}),
        ("deleteComponent", {"index": 2, "componentId": "slide_background"}),
        ("deleteComponent", {"index": 2, "componentId": "nope"}),
        ("deleteElement", {"index": 1, "elementPath": "components[0].elements[1]"}),
        ("deleteElement", {"index": 1, "elementPath": "components[1]"}),
        ("addComponent", {"index": 1, "component": J({"id": "note", "position": {"x": 100, "y": 600}, "elements": [
            {"type": "text", "text": "Added note", "size": {"width": 400, "height": 60}}]})}),
        ("createComponent", {"index": 1, "insertIndex": 0, "component": J({"id": "note", "elements": [
            {"type": "text", "text": "Second note"}]})}),
        ("addElement", {"index": 1, "element": J({"type": "text", "text": "Standalone"})}),
        ("addElement", {"index": 1, "componentId": "note", "insertIndex": 0, "element": J(
            {"type": "text", "text": "Inner", "position": {"x": 0, "y": 70}, "size": {"width": 200, "height": 40}})}),
        ("addElement", {"index": 1, "element": J({"type": "vector", "shape": "polygon", "closed": True,
                                                  "points": [{"x": 0, "y": 0}, {"x": 100, "y": 0}, {"x": 50, "y": 80}],
                                                  "fill": {"color": "#00FF00"}})}),
        ("addElement", {"index": 1, "element": "[1, 2]"}),
        ("addElement", {"index": 1, "componentId": "missing", "element": J({"type": "text", "text": "x"})}),
        ("updateComponent", {"index": 1, "componentId": "note", "component": J({"elements": [
            {"type": "text", "text": "Replaced", "size": {"width": 300, "height": 50}}]})}),
        ("updateComponent", {"index": 1, "componentId": "note", "component": J({"description": "no elements"})}),
    ]),
    ('EDIT_CHART add a bar chart titled "Sales" with North 10, South 20, East 30.5', [
        ("addElement", {"index": 1, "element": J({"type": "chart", "chart_type": "bar"})}),
        ("addComponent", {"index": 1, "sourceBlockId": CHART_BLOCK, "component": J(CHART_COMPONENT)}),
        ("addComponent", {"index": 1, "sourceBlockId": "bogus", "component": J(CHART_COMPONENT)}),
        ("addComponent", {"index": 1, "sourceBlockId": TABLE_BLOCK, "component": J(CHART_COMPONENT)}),
    ]),
    ("EDIT_TABLE make a table with headers Name, Score data: Alice, 90; Bob, 85", [
        ("addComponent", {"index": 2, "sourceBlockId": TABLE_BLOCK, "component": J(TABLE_COMPONENT)}),
    ]),
    ("EDIT_INFOGRAPHIC add a gauge", [
        ("addInfographic", {"infographicType": "gauge", "target": "existing_slide", "slideIndex": 0,
                            "data": {"min_value": 0, "max_value": 100, "value": 64}}),
        ("addInfographic", {"infographicType": "conversion_funnel", "target": "new_slide", "slideIndex": 3,
                            "data": {"items": [{"value": 100, "heading": "Visitors"}, {"value": 40, "heading": "Leads"}]},
                            "colors": ["#111111", "#222222"], "textColor": "333333"}),
        ("addInfographic", {"infographicType": "gauge", "target": "existing_slide", "slideIndex": 0,
                            "data": {"min_value": 10, "max_value": 5, "value": 7}}),
        ("addInfographic", {"infographicType": "progress_bar", "target": "existing_slide", "slideIndex": 0,
                            "componentId": "right_text_stack", "data": {"value": 30}}),
        ("addInfographic", {"infographicType": "gauge", "target": "existing_slide",
                            "data": {"min_value": 0, "max_value": 100, "value": 64}}),
    ]),
    ("EDIT_DATA tweak the inserted visuals", [
        ("updateElement", {"index": 1, "elementPath": "components[7].elements[1]", "chart": {
            "chartType": "line", "title": "Sales trend", "categories": ["Q1", "Q2", "Q3"],
            "series": [{"name": "2026", "values": [1, 2, 3.5]}], "dataLabels": "top", "legend": False}}),
        ("updateElement", {"index": 1, "elementPath": "components[7].elements[1]", "chart": {
            "categories": ["A"], "series": [{"name": "S", "data": [4, 5]}], "colors": ["#FF0000"]}}),
        ("updateElement", {"index": 1, "elementPath": "components[7].elements[1]", "chart": {"chartType": "pie"}}),
        ("updateElement", {"index": 1, "elementPath": "components[7].elements[1]", "text": "x"}),
        ("updateElement", {"index": 2, "elementPath": "components[4].elements[1]", "tableCell": {
            "section": "rows", "columnIndex": 1, "rowIndex": 0, "text": "95"}}),
        ("updateElement", {"index": 2, "elementPath": "components[4].elements[1]", "tableCell": {
            "section": "columns", "columnIndex": 0, "text": "Person"}}),
        ("updateElement", {"index": 2, "elementPath": "components[4].elements[1]", "tableCell": {
            "section": "rows", "columnIndex": 0, "rowIndex": 9, "text": "x"}}),
        ("updateElement", {"index": 2, "elementPath": "components[4].elements[1]", "table": {
            "columns": ["A", "B"], "rows": [["1", "2"], ["3", "4"], ["5", "6"]]}}),
        ("updateElement", {"index": 2, "elementPath": "components[4].elements[1]", "table": {
            "headers": [{"text": "H1"}, "H2"], "rows": [[{"text": "x"}, "y"]]}}),
        ("updateElement", {"index": 0, "elementPath": "components[4].elements[0]", "infographic": {
            "data": {"min_value": 0, "max_value": 200, "value": 150}, "colors": ["#000000", "#FFFFFF"]}}),
        ("updateElement", {"index": 0, "elementPath": "components[4].elements[0]", "infographic": {
            "data": {"min_value": 5, "max_value": 1, "value": 3}}}),
        ("updateElement", {"index": 0, "elementPath": "components[2].elements[0]", "items": ["a", "b"]}),
        ("addElement", {"index": 0, "element": J({"type": "math", "latex": "x^2", "size": {"width": 200, "height": 60}})}),
        ("updateElement", {"index": 0, "elementPath": "components[5].elements[0]", "text": "$$ y = mx + b $$"}),
        ("updateElement", {"index": 0, "elementPath": "components[5].elements[0]", "text": "$$  $$"}),
        ("addElement", {"index": 0, "element": J({"type": "table", "columns": ["a"], "rows": [["b"]]})}),
        ("addElement", {"index": 0, "element": J({"type": "chart", "chart_type": "bar", "categories": ["a", "b"],
                                                  "series": [{"name": "s", "values": [1, 2]}]})}),
        ("updateElement", {"index": 1, "elementPath": "components[3].elements[0]", "vector": {
            "points": [{"x": 0, "y": 0}, {"x": 50, "y": 0}, {"x": 25, "y": 40}], "closed": True,
            "curve": {"type": "smooth", "tension": 0.5}, "cornerRadii": [2, 2, 2]}}),
    ]),
    ("EDIT_SLIDES add and replace slides", [
        ("saveSlide", {"content": J(SLIDE_CONTENT), "layoutId": "title_description_image", "index": 1,
                       "replaceOldSlideAtIndex": False}),
        ("saveSlide", {"content": J({"right_text_stack": {"primary_heading": 123}}), "layoutId": "title_description_image",
                       "index": 1, "replaceOldSlideAtIndex": False}),
        ("saveSlide", {"content": "[1]", "layoutId": "title_description_image", "index": 1, "replaceOldSlideAtIndex": False}),
        ("saveSlide", {"content": J(SLIDE_CONTENT), "layoutId": "no_such_layout", "index": 1, "replaceOldSlideAtIndex": False}),
        ("updateSlide", {"content": SLIDE_CONTENT | {"left_visual_card": {"main_visual_image": {
                             "image_prompt": "Roasting drum"}}, "right_text_stack": {
                             "primary_heading": "Roasting basics", "supporting_paragraph": PARAGRAPH + " Roast it."}},
                         "layoutId": "title_description_image", "index": 2}),
        ("updateSlide", {"content": J(SLIDE_CONTENT), "layoutId": "title_description_image", "index": 40}),
        ("addNewSlideLayout", {"content": J(SLIDE_CONTENT), "layoutId": "title_description_image", "index": 99}),
    ]),
    ("SMART_SAVE add an html slide", [
        ("saveSlide", {"html": SMART.format(t="Brewing", b="Methods compared."), "index": 1,
                       "replaceOldSlideAtIndex": False, "speakerNote": "Explain methods."}),
        ("saveSlide", {"html": SMART.format(t="Replaced", b="New opening."), "index": 0, "replaceOldSlideAtIndex": True}),
        ("saveSlide", {"html": SMART.format(t="Tail", b="Appended."), "index": 50, "replaceOldSlideAtIndex": False}),
        ("saveSlide", {"html": "<script>alert(1)</script>", "index": 0, "replaceOldSlideAtIndex": True}),
        ("saveSlide", {"html": "<div>x</div>", "index": 30, "replaceOldSlideAtIndex": True}),
    ]),
]

rules, turn_list = [], []
for message, calls in turns:
    marker = message.split()[0]
    turn_list.append({"message": message, **({"deck": "smart"} if marker.startswith("SMART") else {})})
    rules.append({"user": marker, "times": 1,
                  "reply": {"tool_calls": [{"name": n, "arguments": a} for n, a in calls]}})
    rules.append({"user": marker, "reply": {"text": f"{marker} done."}})
(HERE / "script.json").write_text(json.dumps({"rules": rules}, indent=1) + "\n")
(HERE / "turns.json").write_text(json.dumps(turn_list, indent=1) + "\n")
