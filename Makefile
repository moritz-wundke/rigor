.PHONY: build install test lint bench-mock bench-free bench-cloud docs-dev docs-build

build:
	cargo build --release --locked --bin rigor

install:
	cargo install --path crates/rigor-cli --locked

test:
	cargo test --workspace --offline

lint:
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets --offline -- -D warnings

bench-mock:
	mkdir -p target/bench
	cargo run -p rigor-bench --offline -- --mock --dataset rigor-bench/datasets --out target/bench/mock-results.json
	python3 rigor-bench/scripts/report.py target/bench/mock-results.json --csv target/bench/mock-summary.csv

bench-free:
	mkdir -p target/bench
	RIGOR_LOCAL_MODEL=$${RIGOR_LOCAL_MODEL:-ollama/qwen2.5-coder:7b} \
	cargo run -p rigor-bench -- --dataset rigor-bench/datasets --arm rigor-l3 --out target/bench/local-results.json
	python3 rigor-bench/scripts/report.py target/bench/local-results.json --csv target/bench/local-summary.csv

bench-cloud:
	mkdir -p target/bench
	cargo run -p rigor-bench -- --dataset rigor-bench/datasets --out target/bench/cloud-results.json
	python3 rigor-bench/scripts/report.py target/bench/cloud-results.json --csv target/bench/cloud-summary.csv

docs-dev:
	npm --prefix website start

docs-build:
	npm --prefix website run build
