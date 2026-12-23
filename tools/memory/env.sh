# Environment of the mem0 parity suite, sourced by tools/memory/record.sh
# (old stack) and tools/new-stack/check.sh with MEMORY=1 (Rust server).
#
# Needs MEM0_FASTEMBED_CACHE: a cache built by tools/memory/make-test-cache.sh
# (MiniLM + a Qdrant/bm25 stand-in; the upstream default embedder
# BAAI/bge-small-en-v1.5 is not available offline), and, for the Rust server,
# MEM0_SPACY_SITE_PACKAGES: a site-packages directory with en_core_web_sm
# installed (the old stack loads it from its own venv).
: "${MEM0_FASTEMBED_CACHE:?set MEM0_FASTEMBED_CACHE (tools/memory/make-test-cache.sh)}"
export MEM0_ENABLED=true MEM0_TELEMETRY=false HF_HUB_OFFLINE=1 \
  FASTEMBED_CACHE_PATH="$MEM0_FASTEMBED_CACHE" \
  MEM0_EMBEDDER_MODEL=sentence-transformers/all-MiniLM-L6-v2
[ -n "${MEM0_SPACY_SITE_PACKAGES:-}" ] && export PRESENTON_SPACY_MODEL_DIR="$MEM0_SPACY_SITE_PACKAGES"
# The scenarios of the suite (all from parity/scenarios, run in this order).
MEMORY_SCENARIOS=(00-setup 10-provider-settings 40-presentations 50-outline-stream 51-generate-ui-standard 52-generate-api-sync 54-generate-smart 56-chat)
