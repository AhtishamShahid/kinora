"""The goldens, fixtures and suite recordings are recordings of upstream, which has its own name for
things. This puts our names in their place, so that they can be compared as they are. Run it after recording:

    python3 tools/goldens/rename.py [file or directory...]
"""
import gzip, json, re, subprocess, sys

DEFAULT = ["goldens", "parity", "tools/ui-suite/recordings", ":(glob)crates/**/tests/**"]

# Names that belong to upstream's service and repository, or that are stored in decks and databases.
KEEP = re.compile("|".join([
    r"(?:github\.com|ghcr\.io|repos)/presenton/presenton[\w.-]*", r"@presenton/export-core", r"presenton-export-core[\w-]*",
    r"(?:[\w-]+\.)*presenton\.ai\b", r"presenton-public-eu", r"Presenton Open Source", r"Presenton Cloud", r"@presenton_ai", r"Presenton v0\.8",
    r"__presenton_(?:manual_position|offset|child_offsets|ungrouped|items_ungrouped)\b",
    r"presenton_cloud_provider", r"ptc_presenton_open_source", r"presenton_memories", r"presenton-oauth-credentials-v1",
    r"PresentonAI\.Presenton\w*", r"com\.presenton\.presenton",
    # The provider's identifier in the settings.
    r"""\bLLM\\?["']?\s*(?::|=|===|!==|==|!=)\s*\\?["']?presenton\b""",
]))
# What names the service rather than the product.
CLOUD = [
    (r"presenton_cloud", "cloud"), (r"presenton-cloud", "cloud"), (r"presentonCloud", "cloud"), (r"Presenton_?Cloud", "Cloud"),
    (r"auth/presenton\b", "auth/cloud"), (r"auth_presenton_", "auth_cloud_"),
    (r"PRESENTON_(CONNECTED|EMAIL|ISSUER|STATUS)\b", r"CLOUD_\1"), (r"Presenton(Account|Status|Device|Disconnect|Auth|Continue)", r"Cloud\1"),
    (r"presenton(Config|Selected)\b", r"cloud\1"), (r"presenton(_status|_provider_status|_provider_connection|_manager|_provider\b)", r"cloud\1"),
    (r"presenton-status-", "cloud-status-"),
]
# Messages about the service, reworded.
CLOUD += [
    (r"Disconnected from Presenton successfully", "Disconnected from the cloud service"),
    (r"global Presenton provider", "global cloud provider"), (r"Reconnect your Presenton account", "Reconnect your cloud account"),
]
OURS = [("presenton-rs", "kinora"), ("presenton", "kinora"), ("Presenton", "Kinora"), ("PRESENTON", "KINORA"), ("PresentOn", "Kinora")]


def rename(text):
    out, at = [], 0
    for m in KEEP.finditer(text):
        out += [_rename(text[at:m.start()]), m.group()]
        at = m.end()
    return "".join(out + [_rename(text[at:])])


def _rename(text):
    for old, new in CLOUD:
        text = re.sub(old, new, text)
    for old, new in OURS:
        text = text.replace(old, new)
    return text


def _json(text, hook=dict):
    return json.dumps(json.loads(text, object_pairs_hook=hook), ensure_ascii=False, indent=2)


def _in_order(pairs):
    """An object whose keys were in alphabetical order gets its new ones in that order too."""
    renamed = [(rename(k), v) for k, v in pairs]
    return dict(sorted(renamed, key=lambda p: p[0]) if pairs == sorted(pairs, key=lambda p: p[0]) else renamed)


def convert(path):
    with open(path, "rb") as f:
        raw = f.read()
    data = gzip.decompress(raw) if path.endswith(".gz") else raw
    if b"resenton" not in data and b"PRESENTON" not in data:
        return False
    try:
        old = data.decode("utf-8")
    except UnicodeDecodeError:
        return False  # databases and pictures
    if (new := rename(old)) == old:
        return False
    if path.startswith("goldens/") and path.endswith(".json") and _json(old) == old.strip():
        new = rename(_json(old, _in_order)) + old[len(old.rstrip()):]
    data = new.encode()
    with open(path, "wb") as f:
        f.write(gzip.compress(data, mtime=0) if path.endswith(".gz") else data)
    return True


if __name__ == "__main__":
    for path in subprocess.check_output(["git", "ls-files", "-z", *(sys.argv[1:] or DEFAULT)], text=True).split("\0"):
        if path and convert(path):
            print(path)
