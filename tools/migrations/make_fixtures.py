#!/usr/bin/env python3
"""Generate differential fixtures for the Rust port of the alembic chain.

For every historical alembic revision R this creates a SQLite database at R
with the real alembic (``alembic upgrade R`` on an empty file), fills every
table that exists at R with representative rows (including rows that exercise
each data backfill), and stores it gzipped as ``<case>.db.gz``. A copy is then
upgraded with the old stack's own startup code (``migrations._run_migrations``,
i.e. orphan repair + legacy stamping + ``alembic upgrade head``) and dumped to
``<case>.expected.json``. The Rust integration test
(``crates/presenton-server/tests/migrations.rs``) runs the Rust upgrade on each
input and compares its dump with the expected one.

Besides the per-revision cases there are cases for: a pre-alembic database
made by ``create_all`` from an old model set, databases stamped with an orphan
revision, legacy shapes the inference has to recognise, a database already at
head, an unknown (future) revision, and a pre-alembic database the old stack
fails to migrate.

Run with the upstream venv (alembic, sqlalchemy, sqlmodel):

    /path/to/venv/bin/python tools/migrations/make_fixtures.py \
        --upstream /path/to/presenton/servers/fastapi \
        --work /tmp/scratch/mig/fixtures

The work directory is wiped and reused; nothing outside it and the output
directory is written.
"""

from __future__ import annotations

import argparse
import gzip
import json
import os
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO / "crates/presenton-server/tests/fixtures/migrations"

CHAIN = [
    "00b3c27a13bc",
    "f42ad4074449",
    "82abdbc476a7",
    "95b5127e93cd",
    "c7b70d0f31b1",
    "6e4a1b2c3d5f",
    "7f5b2c3d4e6a",
    "8a6c4d2e1f30",
    "9b2d1c4e5f6a",
    "1d9a4c7b8e2f",
    "2c8f4a1b9d7e",
    "5d7e9a1b2c3f",
    "3f2a1b4c5d6e",
    "4b7c9d0e1f2a",
    "a7d4c9e2f1b3",
    "b8e2f4a7c9d1",
    "c9f1a2b3d4e5",
    "d0a2b4c6e8f1",
    "e1b3c5d7f9a2",
    "f3a7c1d9e5b2",
    "c6e8f1a3b5d7",
    "d2f4a6b8c0e1",
    "e4c7a9b2d6f1",
    "026c0ba8b35c",
]
HEAD = CHAIN[-1]


# --------------------------------------------------------------------------
# dump (the Rust test computes exactly the same structure)


def quote_ident(name: str) -> str:
    return '"' + name.replace('"', '""') + '"'


def dump(path: Path) -> dict:
    conn = sqlite3.connect(path)
    try:
        schema = [
            list(row)
            for row in conn.execute(
                "SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY name"
            )
        ]
        tables = {}
        for (name,) in conn.execute(
            "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name"
        ).fetchall():
            columns = [
                row[1]
                for row in conn.execute(f"PRAGMA table_info({quote_ident(name)})")
            ]
            exprs = [f"quote({quote_ident(c)})" for c in columns]
            order = " || char(31) || ".join(exprs)
            rows = [
                list(row)
                for row in conn.execute(
                    f"SELECT {', '.join(exprs)} FROM {quote_ident(name)} ORDER BY {order}"
                )
            ]
            tables[name] = {"columns": columns, "rows": rows}
        return {"schema": schema, "tables": tables}
    finally:
        conn.close()


def render_dump(d: dict) -> str:
    """JSON, one schema entry / row per line (compact but diffable)."""
    def j(v) -> str:
        return json.dumps(v, ensure_ascii=False)

    out = ['{"schema": [']
    out.append(",\n".join(j(entry) for entry in d["schema"]))
    out.append('],\n"tables": {')
    tables = []
    for name, t in d["tables"].items():
        rows = ",\n".join(j(r) for r in t["rows"])
        tables.append(f'{j(name)}: {{"columns": {j(t["columns"])}, "rows": [\n{rows}]}}')
    out.append(",\n".join(tables))
    out.append("}}\n")
    return "\n".join(out)


# --------------------------------------------------------------------------
# alembic helpers


def alembic_upgrade(upstream: Path, db: Path, target: str) -> None:
    from alembic import command
    from alembic.config import Config

    config = Config()
    config.set_main_option("script_location", str(upstream / "alembic"))
    config.set_main_option("sqlalchemy.url", f"sqlite:///{db}")
    command.upgrade(config, target)


def startup_upgrade(upstream: Path, db: Path) -> tuple[bool, str]:
    """Run the old stack's startup migration in a fresh interpreter."""
    env = dict(os.environ)
    env["DATABASE_URL"] = f"sqlite:///{db}"
    env["APP_DATA_DIRECTORY"] = str(db.parent)
    env["MIGRATE_DATABASE_ON_STARTUP"] = "true"
    proc = subprocess.run(
        [sys.executable, __file__, "--startup-upgrade", str(db), "--upstream", str(upstream)],
        cwd=upstream,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    return proc.returncode == 0, proc.stdout + proc.stderr


def _startup_upgrade_main(upstream: Path) -> None:
    sys.path.insert(0, str(upstream))
    os.chdir(upstream)
    import migrations  # noqa: PLC0415  (upstream module)

    migrations._run_migrations()  # noqa: SLF001


# --------------------------------------------------------------------------
# rows


def u(n: int) -> str:
    """A uuid as SQLAlchemy stores it on SQLite (CHAR(32) hex)."""
    return f"{n:032x}"


def dashed(n: int) -> str:
    h = u(n)
    return f"{h[:8]}-{h[8:12]}-{h[12:16]}-{h[16:20]}-{h[20:]}"


T0 = "2026-03-01 10:00:00.000000"
T1 = "2026-03-02 11:30:00.123456"

ALICE, BOB, CAROL = u(0xA11CE), u(0xB0B), u(0xCA201)

TEMPLATE_HEX_UPPER = "ABCDEF0123456789abcdef0123456789"
TEMPLATE_HEX_LOWER = u(0x7E3)
TEMPLATE_DASHED = dashed(0x7E4)
TEMPLATE_CUSTOM = "custom-template"
TEMPLATE_NON_HEX = "g" * 32
TEMPLATE_DASH_32 = "abc-" + "d" * 28


def table_rows() -> dict[str, list[dict]]:
    """Rows per table. Keys that are not columns at a revision are dropped;
    NOT NULL columns without a value get a type-based filler."""
    return {
        "presentations": [
            # JSON 'null' vs SQL NULL, booleans 1/0/NULL
            dict(id=u(1), content="deck one", n_slides=3, language="English",
                 title=None, file_paths="null", outlines=None,
                 created_at=T0, updated_at=T1, layout='{"name": "general"}',
                 structure=None, instructions="be brief", tone="casual",
                 verbosity=None, include_table_of_contents=1,
                 include_title_slide=0, web_search=None, theme="null",
                 version="v2-standard", fonts='["Inter"]', owner_id=BOB,
                 generation_mode="standard", community_design_ids="null"),
            # has a slide with real html -> smart (d2f4)
            dict(id=u(2), content="deck two", version="v1-standard", n_slides=2, language="French",
                 title="Deux", file_paths=None, outlines='{"slides": []}',
                 created_at=T0, updated_at=T0, theme=None, fonts=None,
                 owner_id=None, generation_mode="standard"),
            # only blank / NULL html -> stays standard
            dict(id=u(3), content="deck three", version="v1-standard", n_slides=1, language="English",
                 created_at=T1, updated_at=T1, owner_id=ALICE,
                 generation_mode="standard"),
            # already smart
            dict(id=u(4), content="deck four", version="v1-standard", n_slides=0, language="German",
                 created_at=T1, updated_at=T1, generation_mode="smart"),
            # upper-case mode with html -> rewritten to 'smart'
            dict(id=u(5), content="deck five", version="v1-standard", n_slides=4, language="English",
                 created_at=T0, updated_at=T1, generation_mode="SMART",
                 community_design_ids='["a", "b"]'),
            # dashed id: slides reference the hex form, so no match
            dict(id=dashed(6), content="deck six", version="v1-standard", n_slides=1, language="English",
                 created_at=T0, updated_at=T0, generation_mode="standard"),
        ],
        "slides": [
            dict(id=u(101), presentation=u(2), layout_group="general",
                 layout="general:title", index=0, content='{"title": "x"}',
                 html_content="<div>x</div>", speaker_note=None,
                 properties="null", ui=None, owner_id=None),
            dict(id=u(102), presentation=u(3), layout_group="general",
                 layout="general:bullets", index=0, content=None,
                 html_content="   ", speaker_note="note", properties=None,
                 ui='{"a": 1}', owner_id=ALICE),
            dict(id=u(103), presentation=u(3), layout_group="general",
                 layout="general:bullets", index=1, content="null",
                 html_content=None),
            dict(id=u(104), presentation=u(5), layout_group="general",
                 layout="general:x", index=0, html_content=""),
            dict(id=u(105), presentation=u(5), layout_group="general",
                 layout="general:x", index=1, html_content="\n<p>hi</p>\n"),
            dict(id=u(106), presentation=u(6), layout_group="general",
                 layout="general:x", index=0, html_content="<p>orphan</p>"),
            dict(id=u(107), presentation=None, layout_group="general",
                 layout="general:x", index=0, html_content="<p>none</p>"),
        ],
        "presentation_layout_codes": [
            dict(id=1, presentation=u(1), layout_id="l1", layout_name="Layout 1",
                 layout_code="<div/>", fonts='["Inter"]', created_at=T0,
                 updated_at=T1, owner_id=BOB),
            dict(id=7, presentation=u(2), layout_id="l2", layout_name="Layout 2",
                 layout_code=None, fonts=None, created_at=T0, updated_at=T0),
        ],
        "templates": [
            dict(id=u(201), name="Old template", description=None, created_at=T0,
                 owner_id=None),
            dict(id=u(202), name="Other", description="desc", created_at=T1,
                 owner_id=CAROL),
        ],
        "keyvaluesqlmodel": [
            dict(id=u(301), key="json-null", value="null"),
            dict(id=u(302), key="sql-null", value=None),
            dict(id=u(303), key="real", value=1.5),
            dict(id=u(304), key="object", value='{"a": [1, 2, {"b": null}]}'),
            dict(id=u(305), key="int", value=42),
            dict(id=u(306), key="unicode", value='"héllo \u2603"'),
        ],
        "imageasset": [
            dict(id=u(401), created_at=T0, is_uploaded=1, path="/app/images/a.png",
                 extras=b"\x00\xff", owner_id=BOB),
            dict(id=u(402), created_at=T1, is_uploaded=0, path="/app/images/b.png",
                 extras=None),
        ],
        "ollamapullstatus": [
            dict(id="llama3", last_updated=None, status='{"status": "pulling"}'),
        ],
        "webhook_subscriptions": [
            dict(id="wh1", created_at=T0, url="https://example.invalid/hook",
                 secret=None, event="presentation.generation.completed",
                 owner_id=ALICE),
        ],
        "async_presentation_generation_tasks": [
            dict(id="task-a", status="processing", message=None, error=None,
                 created_at=T0, updated_at=T1, data="null", owner_id=None),
            dict(id="task-b", status="completed", message="done",
                 error='{"x": 1}', created_at=T0, updated_at=T1,
                 data='{"presentation_id": "p"}'),
        ],
        "template_create_infos": [
            dict(id=u(501), fonts=None, pptx_url="/f.pptx", slide_htmls="[]",
                 slide_image_urls='["a.png"]', created_at=T0, owner_id=None),
        ],
        "chat_history_messages": [
            dict(id=u(601), presentation_id=u(1), conversation_id=u(701),
                 position=0, role="user", content="hello", created_at=T0,
                 tool_calls=None, template_v2_id=None, owner_id=BOB),
            dict(id=u(602), presentation_id=u(1), conversation_id=u(701),
                 position=1, role="assistant", content="hi", created_at=T1,
                 tool_calls='[{"name": "x"}]',
                 template_v2_id=TEMPLATE_HEX_UPPER),
            dict(id=u(603), presentation_id=u(2), conversation_id=u(702),
                 position=0, role="user", content="q", created_at=T1,
                 tool_calls="null", template_v2_id=TEMPLATE_HEX_LOWER),
            dict(id=u(604), presentation_id=u(2), conversation_id=u(702),
                 position=1, role="user", content="q2", created_at=T1,
                 template_v2_id=TEMPLATE_CUSTOM),
            dict(id=u(605), presentation_id=u(3), conversation_id=u(703),
                 position=0, role="user", content="q3", created_at=T1,
                 template_v2_id=TEMPLATE_NON_HEX),
        ],
        "template_v2": [
            dict(id=TEMPLATE_HEX_UPPER, name="Upper hex", description=None,
                 raw_layouts=None, components="null", layouts='{"layouts": []}',
                 assets=None, created_at=T0, updated_at=T1,
                 merged_components=None, is_default=1, owner_id=None,
                 theme='{"colors": {}}'),
            dict(id=TEMPLATE_HEX_LOWER, name="Lower hex", layouts="null",
                 created_at=T0, updated_at=T0, is_default=0, owner_id=BOB),
            dict(id=TEMPLATE_DASHED, name="Dashed", layouts='{"layouts": [1]}',
                 created_at=T0, updated_at=T0),
            dict(id=TEMPLATE_CUSTOM, name="Custom", layouts='{"layouts": []}',
                 created_at=T1, updated_at=T1, description="d"),
            dict(id=TEMPLATE_NON_HEX, name="Non hex", layouts='{"layouts": []}',
                 created_at=T1, updated_at=T1),
            dict(id=TEMPLATE_DASH_32, name="Dash 32", layouts='{"layouts": []}',
                 created_at=T1, updated_at=T1),
        ],
        "font_uploads": [
            dict(id=u(801), created_at=T0, filename="Inter.ttf",
                 path="/fonts/Inter.ttf", normalized_family_name="inter",
                 family_name="Inter", subfamily_name="Regular", full_name=None,
                 postscript_name=None, weight_class=400, width_class=None,
                 format="truetype", size_bytes=1234, extras="null"),
        ],
        "async_tasks": [
            dict(id="at-1", type="presentation_generation", status="processing",
                 message=None, error=None, data=None, created_at=T0,
                 updated_at=T1, owner_id=BOB, payload=None),
            dict(id="at-2", type="presentation_generation", status="pending",
                 created_at=T0, updated_at=T0, data="null"),
            dict(id="at-3", type="export", status="completed", created_at=T0,
                 updated_at=T0, data='{"path": "/x.pptx"}'),
            dict(id="at-4", type="export", status="PROCESSING", created_at=T0,
                 updated_at=T0),
            dict(id="at-5", type="export", status=" processing", created_at=T0,
                 updated_at=T0, error='{"detail": "boom"}'),
            dict(id="at-6", type="export", status="error", created_at=T1,
                 updated_at=T1, message="failed"),
        ],
        "user": [
            # rowid order: alice (not super), bob (first super), carol (super)
            dict(username="alice", created_at=T0, auth_version=1, id=ALICE,
                 hashed_password="h1", is_active=1, is_superuser=0,
                 is_verified=0, admin_slot=None),
            dict(username="bob", created_at=None, auth_version=3, id=BOB,
                 hashed_password="h2", is_active=1, is_superuser=1,
                 is_verified=1, admin_slot="primary"),
            dict(username="carol", created_at=T1, auth_version=1, id=CAROL,
                 hashed_password="h3", is_active=0, is_superuser=1,
                 is_verified=0, admin_slot=None),
        ],
        "access_tokens": [
            dict(token="tok-1", user_id=BOB, created_at=T0),
        ],
        "provider_settings": [
            dict(id=1, config='{"LLM": "openai"}', updated_at=T0),
        ],
        "presenton_cloud_provider": [
            dict(id=1, issuer="https://issuer.invalid", subject="sub",
                 email="a@example.invalid", access_token_encrypted=None,
                 token_expires_at=None, created_at=T0, updated_at=T1),
        ],
        "api_keys": [
            dict(id="k" * 20, secret_hash="sh", token_encrypted=None,
                 user_id=BOB, created_by_id=BOB, label="ci", created_at=T0,
                 expires_at=T1, last_used_at=None, revoked_at=None),
        ],
    }


def filler(decl_type: str, column: str):
    t = decl_type.upper()
    if column == "id" and t == "CHAR(32)":
        raise ValueError("ids must be explicit")
    if t.startswith("CHAR"):
        return u(0xF111)
    if t.startswith("VARCHAR") or t.startswith("TEXT"):
        return "x"
    if t.startswith("INTEGER"):
        return 1
    if t.startswith("DATETIME"):
        return T0
    if t.startswith("BOOLEAN"):
        return 0
    if t.startswith("JSON"):
        return "{}"
    raise ValueError(f"no filler for {decl_type} {column}")


def insert_rows(db: Path, rows: dict[str, list[dict]] | None = None) -> None:
    rows = rows or table_rows()
    conn = sqlite3.connect(db)
    try:
        tables = {
            r[0]
            for r in conn.execute("SELECT name FROM sqlite_master WHERE type='table'")
        }
        for table, table_rows_ in rows.items():
            if table not in tables:
                continue
            info = conn.execute(f"PRAGMA table_info({quote_ident(table)})").fetchall()
            for row in table_rows_:
                values = {}
                for _cid, name, decl, notnull, default, _pk in info:
                    if name in row:
                        value = row[name]
                        if value is None and notnull:
                            if default is not None:
                                continue
                            value = filler(decl, name)
                        values[name] = value
                    elif notnull and default is None:
                        values[name] = filler(decl, name)
                cols = ", ".join(quote_ident(c) for c in values)
                marks = ", ".join("?" for _ in values)
                conn.execute(
                    f"INSERT INTO {quote_ident(table)} ({cols}) VALUES ({marks})",
                    list(values.values()),
                )
        conn.commit()
    finally:
        conn.close()


# --------------------------------------------------------------------------
# cases


class Builder:
    def __init__(self, upstream: Path, work: Path, out: Path):
        self.upstream = upstream
        self.work = work
        self.out = out
        self.manifest: list[dict] = []

    def fresh(self, name: str) -> Path:
        path = self.work / f"{name}.db"
        if path.exists():
            path.unlink()
        return path

    def at(self, name: str, revision: str) -> Path:
        db = self.fresh(name)
        alembic_upgrade(self.upstream, db, revision)
        return db

    def finish(self, name: str, db: Path, description: str, *, expect: str = "upgrade") -> None:
        """Store input fixture and the old stack's result for it."""
        before = dump(db)
        stored = self.out / f"{name}.db.gz"
        with open(db, "rb") as src, gzip.GzipFile(stored, "wb", mtime=0) as dst:
            shutil.copyfileobj(src, dst)
        upgraded = self.work / f"{name}.py-upgraded.db"
        shutil.copyfile(db, upgraded)
        ok, log = startup_upgrade(self.upstream, upgraded)
        entry = {"name": name, "description": description, "expect": expect}
        if expect == "upgrade":
            if not ok:
                raise SystemExit(f"{name}: python upgrade failed:\n{log}")
            result = dump(upgraded)
            (self.out / f"{name}.expected.json").write_text(render_dump(result))
        else:
            # The Rust port must refuse and leave the database untouched.
            if ok:
                raise SystemExit(f"{name}: python upgrade unexpectedly succeeded")
            entry["python_error"] = log.strip().splitlines()[-1]
            (self.out / f"{name}.expected.json").write_text(render_dump(before))
        self.manifest.append(entry)
        print(f"{name}: {expect} ok", flush=True)


def stamp(db: Path, revision: str) -> None:
    conn = sqlite3.connect(db)
    conn.execute("UPDATE alembic_version SET version_num = ?", (revision,))
    conn.commit()
    conn.close()


def execute(db: Path, sql: str) -> None:
    conn = sqlite3.connect(db)
    conn.executescript(sql)
    conn.commit()
    conn.close()


def old_model_set_create_all(db: Path, *, theme: bool, template_create_infos: bool) -> None:
    """``SQLModel.metadata.create_all`` as a pre-alembic Presenton ran it: the
    model set of the init revision (optionally with later additions)."""
    import sqlalchemy as sa
    import sqlmodel

    md = sa.MetaData()
    AutoString = sqlmodel.sql.sqltypes.AutoString
    sa.Table(
        "async_presentation_generation_tasks", md,
        sa.Column("id", AutoString(), primary_key=True),
        sa.Column("status", AutoString(), nullable=False),
        sa.Column("message", AutoString(), nullable=True),
        sa.Column("error", sa.JSON(), nullable=True),
        sa.Column("created_at", sa.DateTime(), nullable=False),
        sa.Column("updated_at", sa.DateTime(), nullable=False),
        sa.Column("data", sa.JSON(), nullable=True),
    )
    sa.Table(
        "imageasset", md,
        sa.Column("id", sa.Uuid(), primary_key=True),
        sa.Column("created_at", sa.DateTime(timezone=True), nullable=False),
        sa.Column("is_uploaded", sa.Boolean(), nullable=False),
        sa.Column("path", AutoString(), nullable=False),
        sa.Column("extras", sa.JSON(), nullable=True),
    )
    sa.Table(
        "keyvaluesqlmodel", md,
        sa.Column("id", sa.Uuid(), primary_key=True),
        sa.Column("key", AutoString(), nullable=False, index=True),
        sa.Column("value", sa.JSON(), nullable=True),
    )
    sa.Table(
        "ollamapullstatus", md,
        sa.Column("id", AutoString(), primary_key=True),
        sa.Column("last_updated", sa.DateTime(), nullable=True),
        sa.Column("status", sa.JSON(), nullable=True),
    )
    sa.Table(
        "presentation_layout_codes", md,
        sa.Column("id", sa.Integer(), primary_key=True),
        sa.Column("presentation", sa.Uuid(), nullable=False, index=True),
        sa.Column("layout_id", AutoString(), nullable=False),
        sa.Column("layout_name", AutoString(), nullable=False),
        sa.Column("layout_code", sa.Text(), nullable=True),
        sa.Column("fonts", sa.JSON(), nullable=True),
        sa.Column("created_at", sa.DateTime(timezone=True), nullable=False),
        sa.Column("updated_at", sa.DateTime(timezone=True), nullable=False),
    )
    presentation_cols = [
        sa.Column("id", sa.Uuid(), primary_key=True),
        sa.Column("content", AutoString(), nullable=False),
        sa.Column("n_slides", sa.Integer(), nullable=False),
        sa.Column("language", AutoString(), nullable=False),
        sa.Column("title", AutoString(), nullable=True),
        sa.Column("file_paths", sa.JSON(), nullable=True),
        sa.Column("outlines", sa.JSON(), nullable=True),
        sa.Column("created_at", sa.DateTime(timezone=True), nullable=False),
        sa.Column("updated_at", sa.DateTime(timezone=True), nullable=False),
        sa.Column("layout", sa.JSON(), nullable=True),
        sa.Column("structure", sa.JSON(), nullable=True),
        sa.Column("instructions", sa.String(), nullable=True),
        sa.Column("tone", sa.String(), nullable=True),
        sa.Column("verbosity", sa.String(), nullable=True),
        sa.Column("include_table_of_contents", sa.Boolean(), nullable=True),
        sa.Column("include_title_slide", sa.Boolean(), nullable=True),
        sa.Column("web_search", sa.Boolean(), nullable=True),
    ]
    if theme:
        presentation_cols.append(sa.Column("theme", sa.JSON(), nullable=True))
    sa.Table("presentations", md, *presentation_cols)
    sa.Table(
        "templates", md,
        sa.Column("id", sa.Uuid(), primary_key=True),
        sa.Column("name", AutoString(), nullable=False),
        sa.Column("description", AutoString(), nullable=True),
        sa.Column("created_at", sa.DateTime(timezone=True), nullable=False),
    )
    sa.Table(
        "webhook_subscriptions", md,
        sa.Column("id", AutoString(), primary_key=True),
        sa.Column("created_at", sa.DateTime(timezone=True), nullable=False),
        sa.Column("url", AutoString(), nullable=False),
        sa.Column("secret", AutoString(), nullable=True),
        sa.Column("event", AutoString(), nullable=False, index=True),
    )
    sa.Table(
        "slides", md,
        sa.Column("id", sa.Uuid(), primary_key=True),
        sa.Column("presentation", sa.Uuid(),
                  sa.ForeignKey("presentations.id", ondelete="CASCADE"),
                  nullable=True, index=True),
        sa.Column("layout_group", AutoString(), nullable=False),
        sa.Column("layout", AutoString(), nullable=False),
        sa.Column("index", sa.Integer(), nullable=False),
        sa.Column("content", sa.JSON(), nullable=True),
        sa.Column("html_content", AutoString(), nullable=True),
        sa.Column("speaker_note", AutoString(), nullable=True),
        sa.Column("properties", sa.JSON(), nullable=True),
    )
    if template_create_infos:
        sa.Table(
            "template_create_infos", md,
            sa.Column("id", sa.Uuid(), primary_key=True),
            sa.Column("fonts", sa.JSON(), nullable=True),
            sa.Column("pptx_url", AutoString(), nullable=True),
            sa.Column("slide_htmls", sa.JSON(), nullable=False),
            sa.Column("slide_image_urls", sa.JSON(), nullable=False),
            sa.Column("created_at", sa.DateTime(timezone=True), nullable=False),
        )
    engine = sa.create_engine(f"sqlite:///{db}")
    md.create_all(engine)
    engine.dispose()


def head_model_set_create_all(upstream: Path, db: Path) -> None:
    """What the old stack does with MIGRATE_DATABASE_ON_STARTUP=false."""
    sys.path.insert(0, str(upstream))
    import sqlalchemy as sa
    from sqlmodel import SQLModel

    import alembic  # noqa: F401
    # Importing env-style: register every model with SQLModel.metadata.
    from models.sql.async_task import AsyncTaskModel  # noqa: F401
    from models.sql.async_presentation_generation_status import (  # noqa: F401
        AsyncPresentationGenerationTaskModel,
    )
    from models.sql.chat_history_message import ChatHistoryMessageModel  # noqa: F401
    from models.sql.font_upload import FontUpload  # noqa: F401
    from models.sql.image_asset import ImageAsset  # noqa: F401
    from models.sql.key_value import KeyValueSqlModel  # noqa: F401
    from models.sql.ollama_pull_status import OllamaPullStatus  # noqa: F401
    from models.sql.presentation import PresentationModel  # noqa: F401
    from models.sql.slide import SlideModel  # noqa: F401
    from models.sql.template_v2 import TemplateV2  # noqa: F401
    from models.sql.webhook_subscription import WebhookSubscription  # noqa: F401
    from models.sql.user import User  # noqa: F401
    from models.sql.api_key import ApiKey  # noqa: F401
    from models.sql.provider_settings import ProviderSettings  # noqa: F401
    from models.sql.presenton_cloud_provider import PresentonCloudProvider  # noqa: F401

    engine = sa.create_engine(f"sqlite:///{db}")
    SQLModel.metadata.create_all(engine)
    engine.dispose()


def build(b: Builder) -> None:
    # 1. one case per historical revision (the head case is "already at head")
    for revision in CHAIN:
        name = f"rev_{CHAIN.index(revision):02d}_{revision}"
        db = b.at(name, revision)
        insert_rows(db)
        desc = "alembic upgrade to this revision, representative rows"
        if revision == HEAD:
            desc = "already at head: must be left as is"
        b.finish(name, db, desc)

    # 2. backfill branches that need different data than the generic rows
    db = b.at("e1b3_no_superuser", "d0a2b4c6e8f1")
    rows = table_rows()
    for row in rows["user"]:
        row["is_superuser"] = 0
    insert_rows(db, rows)
    b.finish("e1b3_no_superuser", db, "primary admin slot backfill with no superuser")

    db = b.at("e1b3_dashed_superuser_id", "d0a2b4c6e8f1")
    rows = table_rows()
    rows["user"] = [
        dict(username="dave", created_at=T0, id="{" + dashed(0xDA7E).upper() + "}",
             hashed_password="h", is_active=1, is_superuser=1, is_verified=1),
        dict(username="erin", created_at=T0, id=u(0xE41), hashed_password="h",
             is_active=1, is_superuser=1, is_verified=1),
    ]
    insert_rows(db, rows)
    b.finish(
        "e1b3_dashed_superuser_id", db,
        "first superuser id is not in CHAR(32) form: UPDATE matches nothing",
    )

    db = b.at("e1b3_text_true_superuser", "d0a2b4c6e8f1")
    rows = table_rows()
    rows["user"][1]["is_superuser"] = "true"
    rows["user"][2]["is_superuser"] = 1
    insert_rows(db, rows)
    b.finish("e1b3_text_true_superuser", db, "is_superuser stored as 'true' text is skipped")

    db = b.at("rev_empty_tables_5d7e", "5d7e9a1b2c3f")
    b.finish("rev_empty_tables_5d7e", db, "no rows at all at 5d7e9a1b2c3f")

    # 3. pre-alembic databases (no alembic_version): stamped from the schema
    db = b.fresh("legacy_create_all_init")
    old_model_set_create_all(db, theme=False, template_create_infos=False)
    insert_rows(db)
    b.finish("legacy_create_all_init", db, "create_all of the init model set, no alembic_version")

    db = b.fresh("legacy_create_all_theme_tci")
    old_model_set_create_all(db, theme=True, template_create_infos=True)
    insert_rows(db)
    b.finish(
        "legacy_create_all_theme_tci", db,
        "create_all with presentations.theme and template_create_infos -> stamped 95b5127e93cd",
    )

    db = b.fresh("legacy_create_all_theme")
    old_model_set_create_all(db, theme=True, template_create_infos=False)
    insert_rows(db)
    b.finish("legacy_create_all_theme", db, "create_all with presentations.theme -> stamped 82abdbc476a7")

    db = b.at("legacy_empty_version_table", "b8e2f4a7c9d1")
    insert_rows(db)
    execute(db, "DELETE FROM alembic_version;")
    b.finish("legacy_empty_version_table", db, "alembic_version exists but is empty")

    db = b.at("legacy_template_v2_uuid_ids", "5d7e9a1b2c3f")
    execute(db, """
        DROP INDEX ix_chat_history_messages_template_v2_id;
        DROP TABLE alembic_version;
        CREATE TABLE tv2 (
            id CHAR(32) NOT NULL,
            name VARCHAR NOT NULL,
            description VARCHAR,
            raw_layouts JSON,
            components JSON,
            layouts JSON,
            assets JSON,
            created_at DATETIME NOT NULL,
            updated_at DATETIME NOT NULL,
            merged_components JSON,
            PRIMARY KEY (id)
        );
        DROP TABLE template_v2;
        ALTER TABLE tv2 RENAME TO template_v2;
        CREATE TABLE chm (
            id CHAR(32) NOT NULL,
            presentation_id CHAR(32),
            conversation_id CHAR(32) NOT NULL,
            position INTEGER NOT NULL,
            role VARCHAR NOT NULL,
            content TEXT NOT NULL,
            created_at DATETIME NOT NULL,
            tool_calls JSON,
            template_v2_id CHAR(32),
            PRIMARY KEY (id),
            CONSTRAINT fk_chat_history_messages_template_v2_id_template_v2 FOREIGN KEY(template_v2_id) REFERENCES template_v2 (id) ON DELETE CASCADE,
            FOREIGN KEY(presentation_id) REFERENCES presentations (id) ON DELETE CASCADE
        );
        DROP TABLE chat_history_messages;
        ALTER TABLE chm RENAME TO chat_history_messages;
        CREATE INDEX ix_chat_history_messages_conversation_id ON chat_history_messages (conversation_id);
        CREATE INDEX ix_chat_history_messages_position ON chat_history_messages (position);
        CREATE INDEX ix_chat_history_messages_presentation_id ON chat_history_messages (presentation_id);
        CREATE INDEX ix_chat_history_messages_template_v2_id ON chat_history_messages (template_v2_id);
        DROP INDEX ix_webhook_subscriptions_event;
        DROP TABLE webhook_subscriptions;
        CREATE TABLE webhook_subscriptions (
            id VARCHAR NOT NULL,
            created_at DATETIME NOT NULL,
            url VARCHAR NOT NULL,
            secret VARCHAR,
            event VARCHAR NOT NULL,
            PRIMARY KEY (id),
            CONSTRAINT "ck_wh_event" CHECK (length(event) > 0),
            UNIQUE (url)
        );
        CREATE INDEX ix_webhook_subscriptions_event ON webhook_subscriptions (event);
    """)
    insert_rows(db)
    b.finish(
        "legacy_template_v2_uuid_ids", db,
        "template_v2.id / chat template_v2_id stored as Uuid CHAR(32), unversioned -> 5d7e9a1b2c3f; "
        "webhook_subscriptions has a named CHECK and an unnamed UNIQUE kept by the c9f1 rebuild",
    )

    # 4. orphan revisions (shipped once, later folded): re-stamped from schema
    db = b.at("orphan_presentation_version", "6e4a1b2c3d5f")
    insert_rows(db)
    stamp(db, "2d7c8f9a0b1c")
    b.finish("orphan_presentation_version", db, "stamped with folded revision 2d7c8f9a0b1c")

    db = b.at("orphan_template_v2_clusters", "c7b70d0f31b1")
    execute(db, """
        CREATE TABLE template_v2 (
            id VARCHAR NOT NULL,
            name VARCHAR NOT NULL,
            layouts JSON NOT NULL,
            cluster_candidates JSON,
            clusters JSON,
            created_at DATETIME NOT NULL,
            updated_at DATETIME NOT NULL,
            PRIMARY KEY (id)
        );
    """)
    rows = table_rows()
    for row in rows["template_v2"]:
        row["cluster_candidates"] = '{"c": 1}'
        row["clusters"] = None
    insert_rows(db, rows)
    stamp(db, "4b2c5d6e7f8a")
    b.finish(
        "orphan_template_v2_clusters", db,
        "folded template_v2 revision: add optional columns, drop cluster columns",
    )

    db = b.at("orphan_late_theme", "e4c7a9b2d6f1")
    insert_rows(db)
    stamp(db, "a4b6c8d0e2f4")
    b.finish("orphan_late_theme", db, "stamped with renamed revision a4b6c8d0e2f4")

    # 5. a legacy user table with odd features, rebuilt by d0a2 (drop email):
    #    exercises the batch-mode emulation on reflected constraints/types.
    db = b.at("legacy_user_email_quirks", "c9f1a2b3d4e5")
    execute(db, """
        DROP INDEX ix_user_username;
        DROP TABLE user;
        CREATE TABLE user (
            username VARCHAR(128) NOT NULL,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            auth_version INTEGER DEFAULT 1 NOT NULL,
            id CHAR(32) NOT NULL,
            email VARCHAR(320),
            hashed_password VARCHAR(1024) NOT NULL,
            is_active BOOLEAN NOT NULL,
            is_superuser BOOLEAN NOT NULL,
            is_verified BOOLEAN NOT NULL,
            score DOUBLE PRECISION DEFAULT 10,
            legacy_rank INT(11) DEFAULT (2 + 3),
            nickname VARCHAR (64) UNIQUE,
            "Mixed Case" TEXT DEFAULT 'it''s',
            inviter_id CHAR(32) REFERENCES user (id) ON DELETE SET NULL,
            amount NUMERIC(10, 2),
            PRIMARY KEY (id),
            CONSTRAINT uq_user_email_hash UNIQUE (hashed_password, email),
            CHECK (is_active IN (0, 1)),
            CONSTRAINT fk_user_inviter FOREIGN KEY(inviter_id) REFERENCES user (id) ON UPDATE CASCADE ON DELETE CASCADE
        );
        CREATE UNIQUE INDEX ix_user_username ON user (username);
        CREATE INDEX ix_user_email ON user (email);
        CREATE INDEX ix_user_lower_name ON user (lower(username));
        CREATE INDEX ix_user_flags ON user (is_active, is_superuser);
        DROP TABLE alembic_version;
    """)
    rows = table_rows()
    rows["user"][0].update(email="alice@example.invalid", score=2.5, legacy_rank=7,
                           nickname="al", amount=12.5)
    rows["user"][1].update(email=None, nickname="bobby", inviter_id=ALICE)
    rows["user"][2].update(email="c@example.invalid", **{"Mixed Case": "MC"})
    insert_rows(db, rows)
    b.finish(
        "legacy_user_email_quirks", db,
        "unversioned, user has email + odd constraints/types/defaults/indexes -> c9f1, d0a2 rebuilds user",
    )

    # 6. refusals: the Rust port must refuse and leave the file untouched
    db = b.at("unknown_future_revision", HEAD)
    insert_rows(db)
    stamp(db, "fedcba987654")
    b.finish("unknown_future_revision", db, "revision from a newer Presenton", expect="refuse")

    db = b.fresh("legacy_create_all_head_models")
    head_model_set_create_all(b.upstream, db)
    insert_rows(db)
    b.finish(
        "legacy_create_all_head_models", db,
        "create_all of the head model set without alembic_version: the old stack "
        "stamps e4c7a9b2d6f1 and then fails creating api_keys",
        expect="refuse",
    )

    # 7. an empty database file and one with only an empty alembic_version
    db = b.fresh("empty_file")
    sqlite3.connect(db).close()
    b.finish("empty_file", db, "zero tables: full schema is created")

    db = b.fresh("only_empty_alembic_version")
    execute(db, """
        CREATE TABLE alembic_version (
        \tversion_num VARCHAR(32) NOT NULL, 
        \tCONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)
        );
    """.replace("        \t", "\t"))
    b.finish("only_empty_alembic_version", db, "only an empty alembic_version: upgrade from base")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--upstream", required=True, type=Path,
                        help="upstream servers/fastapi directory")
    parser.add_argument("--work", type=Path, help="scratch directory (wiped)")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--startup-upgrade", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    upstream = args.upstream.resolve()

    if args.startup_upgrade:
        _startup_upgrade_main(upstream)
        return

    if args.work is None:
        parser.error("--work is required")
    work = args.work.resolve()
    if work.exists():
        shutil.rmtree(work)
    work.mkdir(parents=True)
    out = args.out.resolve()
    if out.exists():
        for stale in out.iterdir():
            stale.unlink()
    out.mkdir(parents=True, exist_ok=True)

    sys.path.insert(0, str(upstream))
    os.chdir(upstream)
    builder = Builder(upstream, work, out)
    build(builder)
    (out / "manifest.json").write_text(json.dumps(builder.manifest, indent=1) + "\n")


if __name__ == "__main__":
    main()
