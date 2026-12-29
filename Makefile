.PHONY: test clippy audit deps check-android apk-debug apk-release monitor

test:
	tini -s -- cargo test --locked --workspace --no-fail-fast

clippy:
	cargo clippy --locked --workspace --all-targets -- -D warnings

audit:
	python3 scripts/android.py audit

deps:
	python3 scripts/android.py deps

check-android:
	python3 scripts/android.py check

apk-debug:
	python3 scripts/android.py build --profile debug

apk-release:
	python3 scripts/android.py build --profile release

monitor:
	cargo build --locked --release -p ruserbox-monitor
