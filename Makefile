PREFIX  ?= $(HOME)/.local
BIN     := $(PREFIX)/bin
APPS    := $(PREFIX)/share/applications
ICONS   := $(PREFIX)/share/icons/hicolor
SIZES   := 16 24 32 48 64 128 256 512
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# A release tarball installs its prebuilt binary with `make install BINARY=./zyft`.
BINARY  ?= target/release/zyft
DIST    := zyft-$(VERSION)-x86_64-linux

.PHONY: build run test lint install uninstall dist screenshots FORCE

build:
	cargo build --release

run:
	cargo run -- $(ARGS)

test:
	cargo test

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

target/release/zyft: FORCE
	cargo build --release

install: $(BINARY)
	install -Dm755 $(BINARY) $(BIN)/zyft
	install -Dm644 data/zyft.desktop $(APPS)/zyft.desktop
	for s in $(SIZES); do \
		install -Dm644 data/icons/hicolor/$${s}x$${s}/apps/dev.zyft.Zyft.png \
			$(ICONS)/$${s}x$${s}/apps/dev.zyft.Zyft.png; \
	done
	-gtk-update-icon-cache -q -t $(ICONS)
	-update-desktop-database $(APPS)

uninstall:
	rm -f $(BIN)/zyft $(APPS)/zyft.desktop
	for s in $(SIZES); do rm -f $(ICONS)/$${s}x$${s}/apps/dev.zyft.Zyft.png; done
	-gtk-update-icon-cache -q -t $(ICONS)
	-update-desktop-database $(APPS)

# Release tarball: prebuilt binary + desktop file, icons, Makefile and docs.
dist: build
	rm -rf dist/$(DIST)
	mkdir -p dist/$(DIST)
	cp target/release/zyft Makefile README.md LICENSE CHANGELOG.md dist/$(DIST)/
	cp -r data dist/$(DIST)/
	tar -C dist -czf dist/$(DIST).tar.gz $(DIST)
	cd dist && sha256sum $(DIST).tar.gz > $(DIST).tar.gz.sha256
	@echo dist/$(DIST).tar.gz

screenshots:
	scripts/screenshots.sh

FORCE:
