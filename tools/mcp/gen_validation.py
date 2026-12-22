"""Fixtures for the MCP transport's body parsing: the `Parse error: ...` and
`Validation error: ...` messages the upstream Streamable HTTP transport
returns, the JSON-RPC message kind each valid body is read as, and the
pydantic JSON / Python repr renderings of assorted values.

  python tools/mcp/gen_validation.py <out.json>   (upstream venv)
"""
import json
import sys

import pydantic_core
from mcp_types import JSONRPCError, JSONRPCNotification, JSONRPCRequest, JSONRPCResponse, jsonrpc_message_adapter
from pydantic import ValidationError

BODIES = [
    '{not json', '', '{"a":1} x', '{"a":', '{', '[', 'nul', 'tru', '"abc', '{"a" 1}', '{"a":1,}', '[1,]',
    '  ', '\n{"a":\n', '{"a":1}\n\n x', '01', '-', '1e', '"\\x"', '{"a":"\\ud800"}', '\u00e9', '{"a":1}{',
    '[]', '1', 'null', '"x"', 'true', '1.5', '[1,2]', '{}',
    '{"foo":1}',
    '{"jsonrpc":"1.0","id":1,"method":"ping"}',
    '{"jsonrpc":"2.0","id":1.5,"method":"ping"}',
    '{"jsonrpc":"2.0","id":null,"method":"ping"}',
    '{"jsonrpc":"2.0","id":true,"method":"ping"}',
    '{"jsonrpc":"2.0","id":[1],"method":"ping"}',
    '{"jsonrpc":"2.0","id":1,"method":5}',
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":[1]}',
    '{"jsonrpc":"2.0","id":1,"method":"x","params":null}',
    '{"jsonrpc":"2.0","id":1,"method":"x","params":"p"}',
    '{"jsonrpc":"2.0","idx":"' + "a" * 200 + '"}',
    '{"jsonrpc":2,"id":1,"method":"ping"}',
    '{"jsonrpc":"2.0","id":1}',
    '{"jsonrpc":"2.0","id":1,"result":5}',
    '{"jsonrpc":"2.0","id":1,"result":{}}',
    '{"jsonrpc":"2.0","id":"a","error":{"code":1,"message":"m"}}',
    '{"jsonrpc":"2.0","id":null,"error":{"code":1,"message":"m"}}',
    '{"jsonrpc":"2.0","id":1,"error":{"code":"x"}}',
    '{"jsonrpc":"2.0","id":1,"error":5}',
    '{"jsonrpc":"2.0","method":"notifications/initialized"}',
    '{"jsonrpc":"2.0","method":"n","params":{"a":[1,2.5,true,null,"s\'q"]}}',
    '{"jsonrpc":"2.0","method":7,"id":"x","extra":{"k":"v"}}',
    '{"jsonrpc":null}',
    '{"jsonrpc":"2.0","id":12345678901234567890,"method":"ping"}',
    '{"jsonrpc":"2.0","id":-3,"method":"ping"}',
    '{"jsonrpc":"2.0","id":"","method":""}',
    '{"method":"ping","id":1,"jsonrpc":"2.0","params":{}}',
    '{"jsonrpc":"2.0","id":1,"method":"ping","params":{"_meta":{"progressToken":1}}}',
    '{"jsonrpc":"2.0","method":"x","params":[]}',
    '{"jsonrpc":"2.0","id":{"a":1},"method":{"b":2}}',
    '{"jsonrpc":"2.0","id":"q\\"uote\'s","method":"x\\n\\ty\\u0001\\u00e9\\u2603"}',
]

VALUES = [
    1.0, 1e16, 1e15, 1e-5, 1e-6, 0.0001, 2.5e-5, 1.5e300, 0.1, -0.0, 5e-324, 123456789012345678.0,
    1.7976931348623157e308, 9999000000000000.0, 1e21, 0.00030000000000000003, -1.5e-7, 3.0e-310,
    0, -1, 2**63 - 1, 2**64 - 1, True, False, None,
    "", "a'b", 'a"b', "a'b\"c", "\\", "\n\t\r", "\x00\x1f\x7f\x80\x9f\xa0", "\u00e9\u2603\U0001f600", "\u2028\u0085\ufeff",
    "\ud7ff\ue000",
    [], {}, [1, "x", None, [True]], {"k": {"n": [1.5]}, "b": False},
]


def classify(msg):
    for cls, name in ((JSONRPCRequest, "request"), (JSONRPCNotification, "notification"),
                      (JSONRPCResponse, "response"), (JSONRPCError, "error")):
        if isinstance(msg, cls):
            return name
    return "?"


def main():
    out = {"bodies": [], "values": []}
    for body in BODIES:
        case = {"body": body}
        try:
            raw = pydantic_core.from_json(body.encode())
        except ValueError as e:
            case["parse_error"] = f"Parse error: {e}"
            out["bodies"].append(case)
            continue
        try:
            msg = jsonrpc_message_adapter.validate_python(raw, by_name=False)
            case["kind"] = classify(msg)
            case["dump"] = msg.model_dump_json(by_alias=True, exclude_unset=True)
        except ValidationError as e:
            case["validation_error"] = f"Validation error: {e}"
        out["bodies"].append(case)
    for v in VALUES:
        out["values"].append({
            "json": json.dumps(v),
            "pydantic": pydantic_core.to_json(v).decode(),
            "repr": repr(v),
        })
    with open(sys.argv[1], "w") as f:
        json.dump(out, f, ensure_ascii=False, indent=1)
        f.write("\n")


if __name__ == "__main__":
    main()
