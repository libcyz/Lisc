CARGO ?= cargo
PREFIX ?= /usr/local
TUI_BIN := target/release/lisc
GUI_BIN := target/release/lisc-gui

.PHONY: all tui gui test probe probe-gui install install-gui clean

all: tui gui

tui:
	$(CARGO) build --release --bin lisc

gui:
	$(CARGO) build --release -p lisc-gui

test:
	$(CARGO) test --workspace

probe: tui
	$(TUI_BIN) --probe

probe-gui: gui
	$(GUI_BIN) --probe

install: tui
	install -Dm755 $(TUI_BIN) $(DESTDIR)$(PREFIX)/bin/lisc

install-gui: gui
	install -Dm755 $(GUI_BIN) $(DESTDIR)$(PREFIX)/bin/lisc-gui
	install -Dm644 assets/icon.png $(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps/lisc-gui.png
	install -Dm644 assets/lisc-gui.desktop $(DESTDIR)$(PREFIX)/share/applications/lisc-gui.desktop
	@if [ -z "$(DESTDIR)" ]; then \
		gtk-update-icon-cache -f -t "$(PREFIX)/share/icons/hicolor" 2>/dev/null || true; \
		update-desktop-database "$(PREFIX)/share/applications" 2>/dev/null || true; \
	fi

clean:
	$(CARGO) clean
