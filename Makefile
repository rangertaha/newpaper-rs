# newspaper: news article extraction, a Rust port of newspaper4k.
# Run `make` (or `make help`) to list targets.

CARGO ?= cargo
PREFIX ?= $(HOME)/.local
# Set TARGET (e.g. x86_64-unknown-linux-musl) to build and package static
# binaries for that target instead of the host one.
TARGET ?=
TARGET_DIR ?= $(or $(CARGO_TARGET_DIR),target)
ASSETS := target/dist
DATASETS ?= target/datasets

ifeq ($(TARGET),)
BIN_DIR := $(TARGET_DIR)/release
TARGET_FLAG :=
else
BIN_DIR := $(TARGET_DIR)/$(TARGET)/release
TARGET_FLAG := --target $(TARGET)
endif

.DEFAULT_GOAL := help
.PHONY: help build install install-service assets test fmt fmt-check lint doc docs deny msrv check datasets bench train deb rpm clean

help: ## Show this help
	@grep -E '^[a-zA-Z0-9_-]+:.*?## .*$$' $(MAKEFILE_LIST) \
		| sort \
		| awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-14s\033[0m %s\n", $$1, $$2}'

build: ## Build rnews and newspaperd (honours TARGET)
	$(CARGO) build --release --locked $(TARGET_FLAG)

install: ## Install rnews and newspaperd into PREFIX/bin
	$(CARGO) install --path . --locked --root $(PREFIX)

install-service: install ## Install newspaperd as your systemd user service
	mkdir -p $(HOME)/.config/systemd/user
	sed 's|/usr/bin/newspaperd|$(PREFIX)/bin/newspaperd|' packaging/newspaperd-user.service \
		> $(HOME)/.config/systemd/user/newspaperd.service
	systemctl --user daemon-reload
	@echo "start it with: systemctl --user enable --now newspaperd"

assets: build ## Generate the man pages and shell completions
	mkdir -p $(ASSETS)
	$(BIN_DIR)/rnews --man > $(ASSETS)/rnews.1
	$(BIN_DIR)/newspaperd --man > $(ASSETS)/newspaperd.1
	$(BIN_DIR)/rnews --completions bash > $(ASSETS)/rnews.bash
	$(BIN_DIR)/rnews --completions zsh > $(ASSETS)/_rnews
	$(BIN_DIR)/rnews --completions fish > $(ASSETS)/rnews.fish

test: ## Run the tests
	$(CARGO) test --locked --all-features

fmt: ## Format the code
	$(CARGO) fmt --all

fmt-check: ## Check formatting
	$(CARGO) fmt --all -- --check

lint: ## Run clippy with warnings as errors
	$(CARGO) clippy --all-targets --all-features --locked -- -D warnings

doc: ## Build the API docs, failing on warnings
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --all-features --no-deps --locked

docs: ## Build the documentation site into target/docs-html
	[ -x target/docs-venv/bin/sphinx-build ] || { python3 -m venv target/docs-venv && target/docs-venv/bin/pip install -q -r docs/requirements.txt; }
	target/docs-venv/bin/sphinx-build -W --keep-going -b html docs target/docs-html

deny: ## Check advisories, licenses and sources (needs cargo-deny)
	$(CARGO) deny check

msrv: ## Check the build with the minimum Rust version in Cargo.toml
	$(CARGO) +$$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml) check --all-features --all-targets --locked

check: fmt-check lint test doc deny ## Run everything CI runs

datasets: ## Download the ScrapingHub and NAEB benchmark data sets
	mkdir -p $(DATASETS)
	[ -d $(DATASETS)/sh ] || git clone -q --depth 1 https://github.com/scrapinghub/article-extraction-benchmark $(DATASETS)/sh
	[ -d $(DATASETS)/naeb ] || git clone -q --depth 1 https://github.com/AndyTheFactory/article-extraction-dataset $(DATASETS)/naeb

bench: datasets ## Score extraction on held-out sites (grouped k-fold)
	$(CARGO) build --release --locked --no-default-features --example bench
	PW=1 $(TARGET_DIR)/release/examples/bench kfold \
		$(DATASETS)/sh/ground-truth.json $(DATASETS)/sh/html \
		$(DATASETS)/naeb/articles.json $(DATASETS)/naeb/html

train: datasets ## Retrain the shipped block model on both data sets
	$(CARGO) build --release --locked --no-default-features --example bench
	PW=1 $(TARGET_DIR)/release/examples/bench train resources/model/blocks.json \
		$(DATASETS)/sh/ground-truth.json $(DATASETS)/sh/html \
		$(DATASETS)/naeb/articles.json $(DATASETS)/naeb/html

promote: datasets ## Fold a run's learning (LEARNED=data folder copy) into the shipped models
	$(CARGO) build --release --locked --no-default-features --example bench
	python3 -I scripts/promote-learned.py $(LEARNED) --bench $(TARGET_DIR)/release/examples/bench --datasets $(DATASETS)

deb: assets ## Build a .deb (honours TARGET)
	$(CARGO) deb --no-build --locked $(TARGET_FLAG)

rpm: assets ## Build an .rpm (honours TARGET)
	$(CARGO) generate-rpm $(TARGET_FLAG)

clean: ## Remove build output
	$(CARGO) clean
	rm -rf dist
