# Sourced by scripts/ci-guards.sh from the repo root. Set fail=1 to fail CI.
# HEAD every local_catalog.toml Hugging Face resolve URL; fail on 401/403/404.
# Skip when explicitly disabled, or when the catalog / helper script is absent
# (throwaway fixtures in scripts/test-ci-guards.sh).
if [[ "${GROKHUB_CATALOG_HF_HEAD:-1}" == "0" ]]; then
  echo "ci-guards: catalog HF HEAD skipped (GROKHUB_CATALOG_HF_HEAD=0)"
elif [[ ! -f scripts/catalog-hf-head.sh ]]; then
  echo "ci-guards: catalog HF HEAD skipped (scripts/catalog-hf-head.sh missing)"
elif [[ ! -f crates/grokhub-core/data/local_catalog.toml ]]; then
  echo "ci-guards: catalog HF HEAD skipped (local_catalog.toml missing)"
else
  if ! bash scripts/catalog-hf-head.sh; then
    echo "ci-guards: catalog HF HEAD failed" >&2
    fail=1
  fi
fi
