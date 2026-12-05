PREFIX ?= $(HOME)/.local
BIN    := $(PREFIX)/bin
APPS   := $(PREFIX)/share/applications
ICONS  := $(PREFIX)/share/icons/hicolor
SIZES  := 16 24 32 48 64 128 256 512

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
	for s in $(SIZES); do \
		install -Dm644 data/icons/hicolor/$${s}x$${s}/apps/dev.zyft.Zyft.png \
			$(ICONS)/$${s}x$${s}/apps/dev.zyft.Zyft.png; \
	done
	-gtk-update-icon-cache -q -t $(ICONS)
	-update-desktop-database $(APPS)
