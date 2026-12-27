"""PyInstaller entry: import the package so relative imports resolve."""

from mesh_worker.main import main

if __name__ == "__main__":
    raise SystemExit(main())
