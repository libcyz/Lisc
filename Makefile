CARGO ?= cargo
PREFIX ?= /usr/local
BIN := target/release/lisc

.PHONY: all tui test probe install clean

all: tui

tui:
	$(CARGO) build --release --bin lisc

test:
	$(CARGO) test --workspace

probe: tui
	$(BIN) --probe

install: tui
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/lisc

clean:
	$(CARGO) clean
