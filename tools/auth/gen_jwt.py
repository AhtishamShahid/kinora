#!/usr/bin/env python3
"""JWT fixtures made with PyJWT and `cryptography`, the libraries upstream uses.

    <old-stack venv>/bin/python tools/auth/gen_jwt.py

Writes crates/presenton-server/tests/fixtures/session_tokens.json (HS256
session tokens as FastAPI Users issues them) and
crates/presenton-llm/tests/jwt_data/rs256.json (a service-account assertion
signed with a throwaway key generated here; stored without PEM headers).
"""
import base64
import json
from pathlib import Path

import jwt
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa

ROOT = Path(__file__).resolve().parents[2]
SECRET, USER, AUD = "s3cret", "6f1c1c5e-6a51-4c53-9c0e-0d2b0c9d7a11", ["fastapi-users:auth"]
FUTURE, PAST = 4102444800, 1000000000


def session(claims, secret=SECRET, algorithm="HS256", headers=None):
    return jwt.encode(claims, secret, algorithm=algorithm, headers=headers)


good = {"sub": USER, "av": 3, "aud": AUD, "exp": FUTURE}
none = session(good, None, "none")
h, p, s = session(good).split(".")
tokens = {
    "valid": session(good),
    "valid_string_audience": session({**good, "aud": AUD[0]}),
    "expired": session({**good, "exp": PAST}),
    "no_expiry": session({k: v for k, v in good.items() if k != "exp"}),
    "other_audience": session({**good, "aud": ["other"]}),
    "no_audience": session({k: v for k, v in good.items() if k != "aud"}),
    "no_version": session({k: v for k, v in good.items() if k != "av"}),
    "bad_user": session({**good, "sub": "nobody"}),
    "other_secret": session(good, "other"),
    "hs512": session(good, algorithm="HS512"),
    "none": none,
    "none_with_signature": none + s,
    "tampered": f"{h}.{p[:-2]}AA.{s}",
    "truncated": f"{h}.{p}",
}
(ROOT / "crates/presenton-server/tests/fixtures/session_tokens.json").write_text(
    json.dumps({"secret": SECRET, "user": USER, "version": 3, "tokens": tokens}, indent=1) + "\n")

key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
enc = serialization
body = lambda fmt: "".join(key.private_bytes(enc.Encoding.PEM, fmt, enc.NoEncryption()).decode().splitlines()[1:-1])
b64 = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=").decode()
header = '{"typ":"JWT","alg":"RS256","kid":"key-1"}'
claims = {"iss": "svc@example.iam.gserviceaccount.com", "scope": "https://www.googleapis.com/auth/cloud-platform",
          "aud": "https://oauth2.googleapis.com/token", "iat": 1700000000, "exp": 1700003600}
signed = f"{b64(header.encode())}.{b64(json.dumps(claims, separators=(',', ':')).encode())}"
token = f"{signed}.{b64(key.sign(signed.encode(), padding.PKCS1v15(), hashes.SHA256()))}"
jwt.decode(token, key.public_key(), algorithms=["RS256"], audience=claims["aud"], options={"verify_exp": False})
out = ROOT / "crates/presenton-llm/tests/jwt_data"
out.mkdir(exist_ok=True)
(out / "rs256.json").write_text(json.dumps({
    "pkcs8": body(enc.PrivateFormat.PKCS8), "pkcs1": body(enc.PrivateFormat.TraditionalOpenSSL), "key_id": "key-1",
    "claims": claims, "token": token}, indent=1) + "\n")
