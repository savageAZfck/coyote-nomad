SHELL := /bin/bash
ROOT := $(CURDIR)
COYOTE_APPLE ?= $(HOME)/coyote-apple
TARGET_DIR ?= $(ROOT)/target
CARGO ?= cargo

.PHONY: all build prove clean

all: prove

build:
	@mkdir -p $(ROOT)/bin
	COYOTE_PLUGIN_SRC=$(ROOT)/src/transport.rs CARGO_TARGET_DIR=$(TARGET_DIR) \
		$(CARGO) build --release --offline --manifest-path $(COYOTE_APPLE)/Cargo.toml
	cp $(TARGET_DIR)/release/coyote-apple $(ROOT)/bin/nomad
	chmod +x $(ROOT)/bin/nomad

prove: build
	COYOTE=$(ROOT)/bin/nomad bash tests/prove_nomad.sh

clean:
	rm -rf $(ROOT)/target $(ROOT)/bin $(ROOT)/coyote_out $(ROOT)/coyote_bench $(ROOT)/build
	rm -f $(ROOT)/witness/*.jsonl $(ROOT)/witness/*.json
