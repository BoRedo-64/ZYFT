PREFIX  ?= $(HOME)/.local
BIN     := $(PREFIX)/bin
APPS    := $(PREFIX)/share/applications
ICONS   := $(PREFIX)/share/icons/hicolor
ICON    := data/icons/hicolor/scalable/apps/dev.zyft.Zyft.svg
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# A release tarball installs its prebuilt binary with `make install BINARY=./zyft`.
BINARY  ?= target/release/zyft
DIST    := zyft-$(VERSION)-x86_64-linux

# Omarchy: the themed icon templates go in the user's icon sets, and Omarchy
# links the drawn icon here.
OMARCHY_ICONS ?= $(HOME)/.config/omarchy/icons
OMARCHY_SETS  := papercraft arcade
OMARCHY_LINK  := $(HOME)/.local/share/icons/hicolor/scalable/apps/dev.zyft.Zyft.svg
# Sizes of the PNG icons older versions installed (removed on install).
OLD_SIZES := 16 24 32 48 64 128 256 512

.PHONY: build run test lint install omarchy-icons uninstall dist screenshots FORCE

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
	for s in $(OLD_SIZES); do rm -f $(ICONS)/$${s}x$${s}/apps/dev.zyft.Zyft.png; done
	# The plain icon goes in a fixed-size folder, so a themed icon linked into
	# scalable/ (Omarchy) takes precedence over it.
	install -Dm644 $(ICON) $(ICONS)/512x512/apps/dev.zyft.Zyft.svg
	@$(MAKE) --no-print-directory omarchy-icons
	-gtk-update-icon-cache -q -t $(ICONS)
	-update-desktop-database $(APPS)

# Omarchy only: add the icon templates to the icon sets and draw them in the
# current theme's colors; Omarchy redraws them on every theme switch.
# omarchy-theme-set-icons removes the icons it does not draw, so it only runs
# when Omarchy's own sets are where it looks for them.
omarchy-icons:
	@if [ "$$(id -u)" = 0 ]; then \
		echo "Running as root: skipping the Omarchy themed icon (run make install as your user)"; \
	elif command -v omarchy-theme-set-icons >/dev/null && \
		[ -d "$${OMARCHY_PATH:-/usr/share/omarchy}/icons/papercraft" ]; then \
		for set in $(OMARCHY_SETS); do \
			install -Dm644 data/omarchy-icons/$$set/dev.zyft.Zyft.svg.tpl \
				"$(OMARCHY_ICONS)/$$set/dev.zyft.Zyft.svg.tpl"; \
		done; \
		if [ -f "$(OMARCHY_LINK)" ] && [ ! -L "$(OMARCHY_LINK)" ]; then \
			rm -f "$(OMARCHY_LINK)"; \
		fi; \
		OMARCHY_PATH="$${OMARCHY_PATH:-/usr/share/omarchy}" omarchy-theme-set-icons && \
			echo "Omarchy: ZYFT icon drawn in the current theme"; \
	fi

uninstall:
	rm -f $(BIN)/zyft $(APPS)/zyft.desktop $(ICONS)/512x512/apps/dev.zyft.Zyft.svg
	for s in $(OLD_SIZES); do rm -f $(ICONS)/$${s}x$${s}/apps/dev.zyft.Zyft.png; done
	@if [ "$$(id -u)" != 0 ] && command -v omarchy-theme-set-icons >/dev/null && \
		[ -d "$${OMARCHY_PATH:-/usr/share/omarchy}/icons/papercraft" ]; then \
		for set in $(OMARCHY_SETS); do \
			rm -f "$(OMARCHY_ICONS)/$$set/dev.zyft.Zyft.svg.tpl"; \
		done; \
		OMARCHY_PATH="$${OMARCHY_PATH:-/usr/share/omarchy}" omarchy-theme-set-icons; \
	fi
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
