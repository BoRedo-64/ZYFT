PREFIX ?= $(HOME)/.local
BIN    := $(PREFIX)/bin
APPS   := $(PREFIX)/share/applications

.PHONY: build run test lint install

build:
	cargo build --release

run:
	cargo run -- $(ARGS)

test:
	cargo test

lint:
	cargo fmt --check
	cargo clippy -- -D warnings

install: build
	install -Dm755 target/release/zyft $(BIN)/zyft
	install -Dm644 data/zyft.desktop $(APPS)/zyft.desktop
	-update-desktop-database $(APPS)
