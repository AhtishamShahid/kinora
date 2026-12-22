"""Record upstream's user-message parsers used by the chat insert repairs
(chart rows, table cells, chart title) and the infographic data normalizer
into crates/presenton-server/tests/fixtures/chat/repairs.json.
Run from servers/fastapi with the upstream venv python."""
import json
import os
import sys

sys.path.insert(0, os.getcwd())

from utils.infographic_catalog import normalize_infographic_data
from services.chat.tools import ChatTools

MESSAGES = [
    'add a bar chart titled "Sales" with North 10, South 20, East 30.5',
    "chart: Apples: 3; Pears = 4; Plums - 5",
    "Revenue has 1,200 and Profit has 300 and Cost with 900",
    "UI context: slide 2\nUser message: make a chart of Q1 10, Q2 20, Q3 15",
    "UI context: no marker here 1, 2",
    "only one value 5",
    "the alpha 1 | the beta 2 | category gamma 3 | slide 4 | chart 5",
    "number of goals by team: Reds 4, Blues 7",
    "no. of customers per month Jan 100 Feb 120 Mar 90",
    "a 1, b 2, c 3, d 4, e 5, f 6, g 7, h 8, i 9, j 10, k 11, l 12, m 13, n 14",
    "Age groups: kids 12, teens 30, adults 45.75, seniors -3",
    "make a table with headers Name, Score data: Alice, 90; Bob, 85",
    "first row with City | Population data: Paris | 2.1M\nLyon | 0.5M",
    "columns are Item, Qty, Price data: Tea, 2, 4.50; Coffee, 1; Cake, 3, 6",
    "Name, Score\nAlice, 90\nBob, 85\nEve",
    "table data:",
    "header: A, B",
    "plain text with no data",
    "",
    "Sales by region called 'Regional' with West 5 and East 6",
    "Ünïcode Région 5, Ärger 6",
]
INFOGRAPHICS = [
    ("gauge", {"min_value": 0, "max_value": 100, "value": 64}),
    ("gauge", {"min_value": 10, "max_value": 5, "value": 7}),
    ("progress_bar", {"value": 30}),
    ("progress_bar", {"minValue": 0, "maxValue": 10, "value": "4"}),
    ("conversion_funnel", {"items": [{"value": 100, "heading": "Visitors"}, {"value": 40, "heading": "Leads"}]}),
    ("conversion_funnel", {"items": [{"value": "x", "heading": "Visitors"}]}),
    ("conversion_funnel", {}),
]


def call(fn, *args):
    try:
        return {"ok": fn(*args)}
    except Exception as exc:  # noqa: BLE001
        return {"error": str(exc)}


out = {"messages": [], "infographics": []}
for m in MESSAGES:
    out["messages"].append({
        "message": m,
        "chart_rows": ChatTools._extract_chart_rows_from_user_message(m),
        "table": ChatTools._extract_table_from_user_message(m),
        "title": ChatTools._infer_chart_title_from_user_message(m),
    })
for kind, data in INFOGRAPHICS:
    out["infographics"].append({"type": kind, "data": data, "result": call(normalize_infographic_data, kind, data)})
json.dump(out, open(sys.argv[1], "w"), indent=1, ensure_ascii=False)
