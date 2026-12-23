"""Fixtures for the Rust port of mem0's BM25 text processing.

Runs upstream code (mem0 `lemmatize_for_bm25` with spaCy en_core_web_sm, and
fastembed's `Bm25` sparse encoder) on a corpus and writes, per text:
  {"text", "lemmatized", "tokens": [[text, tag, pos, morph, lemma, norm]],
   "bm25": [[index, value], ...]}   (bm25 of `lemmatized or text`)
The corpus is the message text of the contract LLM recordings (prompts,
JSON, markdown) plus hand-written edge cases.

Usage: venv/bin/python -I tools/memory/lemma_fixtures.py <llm-requests.jsonl> <bm25-model-dir> <out.jsonl.gz> [--debug]
"""
import gzip, json, random, sys

from mem0.utils.lemmatization import lemmatize_for_bm25
from mem0.utils.spacy_models import get_nlp_lemma
from fastembed.sparse.bm25 import Bm25

EDGE = [
    "I'm gonna attend the meetings, y'all! Don't you think it's better?",
    "The children were running faster than the mice; she'd've known.",
    "Visit https://example.com/path?q=1 or mail me at bob@example.org at 10am, 5p.m. or 11:30.",
    "e.g. U.S.A. vs. U.K.: $3.5bn (approx.) -- that's 12% more...",
    "[slide_edit]\nslide_index=1\nuser_edit_prompt=Make it shorter\nedited_slide_content={\"title\": \"Q3 Results\", \"bullets\": [\"Revenue up 12%\", \"Costs down\"]}",
    "[chat_turn]\nturn_created_at=2026-01-02T03:04:05.123456+00:00\nuser=what is on slide 1?\nassistant=Slide 1 covers coffee brewing.",
    "Café naïve résumé — “smart quotes” ‘single’ … ellipsis • bullet ™ © ® ½ ² ³ ① Ⅻ",
    "ROI/KPI-driven, data-driven decision-making; well-known co-operation; 2024-2025 roadmap.",
    "Ain't nothin' gonna stop us, c'mon, let's go! Gotta be quick. Wanna try?",
    "   leading and trailing spaces   \t tabs\t\n\nnewlines\r\nwindows ",
    ":) :-( <3 ^_^ :D (-: ;) =) xD",
    "running runs ran better best worse worst geese feet analyses criteria phenomena data",
    "The quick brown fox jumps over the lazy dog's back; foxes' dens are hidden.",
    "日本語のテキストと中文文本 and Русский текст, العربية, हिन्दी",
    "",
    "a",
    "!!!",
    "it's its it is; who's whose; you're your; they're their there",
    "Mr. Smith & Mrs. Jones met Dr. Brown at 3 o'clock on Jan. 5th, 2024.",
    "build buildings building built; meet meeting met; attend attending attended",
]


def corpus(path, rng):
    texts = []
    with open(path) as f:
        for line in f:
            rec = json.loads(line)
            body = rec.get("body") or {}
            for m in body.get("messages") or []:
                c = m.get("content")
                if isinstance(c, list):
                    c = " ".join(p.get("text", "") for p in c if isinstance(p, dict))
                if isinstance(c, str) and c.strip():
                    texts.append(c)
            for k in ("input", "prompt"):
                v = body.get(k)
                if isinstance(v, str) and v.strip():
                    texts.append(v)
    texts = sorted(set(texts))
    rng.shuffle(texts)
    out = []
    for t in texts[:400]:
        # Pieces of different lengths keep the fixture compact while covering
        # long-document behaviour.
        if len(t) > 3000:
            start = rng.randrange(0, len(t) - 3000)
            t = t[start:start + 3000]
        out.append(t)
    return out


def main():
    rng = random.Random(7)
    texts = EDGE + corpus(sys.argv[1], rng)
    bm25 = Bm25("Qdrant/bm25", specific_model_path=sys.argv[2])
    nlp = get_nlp_lemma()
    debug = "--debug" in sys.argv
    with gzip.open(sys.argv[3], "wt", encoding="utf-8") as out:
        for t in texts:
            lem = lemmatize_for_bm25(t)
            rec = {"text": t, "lemmatized": lem}
            if debug:
                doc = nlp(t.lower())
                rec["tokens"] = [[x.text, x.tag_, x.pos_, str(x.morph), x.lemma_, x.norm_, bool(x.whitespace_)] for x in doc]
            sparse = list(bm25.embed([lem or t]))[0]
            rec["bm25"] = [[int(i), float(v)] for i, v in zip(sparse.indices.tolist(), sparse.values.tolist())]
            out.write(json.dumps(rec, ensure_ascii=False) + "\n")
    print(len(texts))


main()
