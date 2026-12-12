BINARY := lu-cleaner
export MACOSX_DEPLOYMENT_TARGET ?= 12.0
export LU_DIAGNOSTICS_DSN
ifdef VERSION
export LU_VERSION := $(VERSION)
endif
TARGET_DIR := $(if $(CARGO_TARGET_DIR),$(CARGO_TARGET_DIR),target)
CARGO_BIN := $(if $(CARGO_HOME),$(CARGO_HOME),$(HOME)/.cargo)/bin

.PHONY: all build install test vet fmt lint universal clean run docs site-dev site-build
all: build

build:
	cargo build --locked --release
	mkdir -p bin
	install -m 755 "$(TARGET_DIR)/release/$(BINARY)" bin/$(BINARY)

install: build
	mkdir -p "$(CARGO_BIN)"
	install -m 755 bin/$(BINARY) "$(CARGO_BIN)/$(BINARY)"

test:
	cargo test --locked

vet:
	cargo clippy --locked --all-targets -- -D warnings

fmt:
	cargo fmt

lint: vet
	cargo fmt --check

universal:
	cargo build --locked --release --target aarch64-apple-darwin --target x86_64-apple-darwin
	mkdir -p bin
	lipo -create -output bin/$(BINARY)-universal "$(TARGET_DIR)/aarch64-apple-darwin/release/$(BINARY)" "$(TARGET_DIR)/x86_64-apple-darwin/release/$(BINARY)"
	codesign --force --sign - bin/$(BINARY)-universal
	codesign --verify --strict --all-architectures bin/$(BINARY)-universal

clean:
	cargo clean
	$(RM) bin/$(BINARY) bin/$(BINARY)-universal

run: build
	./bin/$(BINARY) $(ARGS)

docs:
	cargo run --locked --quiet -- gen-docs --out site/src/content/docs/reference

site-dev: docs
	cd site && npm install && npm run dev

site-build: docs
	cd site && npm ci && npm run build
