# SPDX-License-Identifier: Apache-2.0
.PHONY: all check-env setup setup-minijinja exp-a exp-b web run20 run21 run22 clean

SHELL := /usr/bin/env bash
PYTHON := $(if $(wildcard .venv/bin/python),.venv/bin/python,python3)
JAVA_HOME ?= $(shell java -XshowSettings:properties -version 2>&1 | awk -F'= ' '/java.home/ {print $$2; exit}')
UNAME_S := $(shell uname -s 2>/dev/null || echo Unknown)

export RUSTFLAGS := -C target-cpu=native
ifeq ($(UNAME_S),Linux)
  ifneq ($(JAVA_HOME),)
    JNI_RUSTFLAGS := -C target-cpu=native -C link-arg=-Wl,-rpath,$(JAVA_HOME)/lib/server
  else
    JNI_RUSTFLAGS := -C target-cpu=native
  endif
else
  JNI_RUSTFLAGS := -C target-cpu=native
endif

check-env:
	@command -v rustc >/dev/null 2>&1 || { echo "ERROR: rustc not found"; exit 1; }
	@command -v cargo >/dev/null 2>&1 || { echo "ERROR: cargo not found"; exit 1; }
	@command -v java >/dev/null 2>&1 || { echo "ERROR: java not found"; exit 1; }
	@command -v mvn >/dev/null 2>&1 || { echo "ERROR: mvn not found"; exit 1; }
	@command -v python3 >/dev/null 2>&1 || { echo "ERROR: python3 not found"; exit 1; }
	@jver=$$(java -version 2>&1 | head -n1 | sed -E 's/.*version "([0-9]+).*/\1/'); \
	  echo "Detected: $$(rustc --version), Java $$jver, $$(mvn -version | head -n1), $$(python3 --version)"; \
	  if [ -z "$$jver" ] || [ "$$jver" -lt 25 ]; then \
	    echo "ERROR: Java >= 25 required (found $$jver)"; exit 1; \
	  fi

setup:
	python3 -m venv .venv
	.venv/bin/pip install --upgrade pip
	.venv/bin/pip install -r requirements.txt

setup-minijinja:
	bash experiments/grand_exp_b_minijinja/setup_minijinja.sh

exp-a: check-env
	$(PYTHON) -u experiments/grand_exp_a_datafusion/generate_tpch_sf1.py
	cd experiments/grand_exp_a_datafusion/java && javac CompiledKernel.java WholeStageJitCompiler.java
	cd experiments/grand_exp_a_datafusion && RUSTFLAGS="$(JNI_RUSTFLAGS)" cargo run --release -- --verify
	cd experiments/grand_exp_a_datafusion && RUSTFLAGS="$(JNI_RUSTFLAGS)" $(abspath $(PYTHON)) -u run_grand_exp_a.py

exp-b:
	@if [ ! -d ".work/minijinja/minijinja" ]; then $(MAKE) setup-minijinja; fi
	cd experiments/grand_exp_b_minijinja/mj_bench && cargo build --release --features jit
	cd experiments/grand_exp_b_minijinja/mj_bench && ./target/release/mj_bench

web: check-env
	cd experiments/realworld_web/java_suite && mvn -q package
	cd experiments/realworld_web/rust_suite && RUSTFLAGS="$(JNI_RUSTFLAGS)" cargo build --release
	cd experiments/realworld_web && RUSTFLAGS="$(JNI_RUSTFLAGS)" $(abspath $(PYTHON)) -u run_all_8.py

run20: check-env
	cd experiments/run20_tiered_zipf/tiered_zipf && cargo build --release
	cd experiments/run20_tiered_zipf/tiered_zipf && javac DumpWorkloads.java TieredZipfBench.java
	cd experiments/run20_tiered_zipf/tiered_zipf && java DumpWorkloads
	cd experiments/run20_tiered_zipf/tiered_zipf && java --enable-native-access=ALL-UNNAMED TieredZipfBench
	cd experiments/run20_tiered_zipf/cranelift && cargo run --release

run21: check-env
	cd experiments/run21_pgo_deopt && cargo run --release
	cd experiments/run21_pgo_deopt && javac PgoDeoptBench.java && java PgoDeoptBench

run22: check-env
	cd experiments/run22_simd_showdown && cargo run --release
	cd experiments/run22_simd_showdown && javac --add-modules jdk.incubator.vector SimdShowdownBench.java && java --add-modules jdk.incubator.vector SimdShowdownBench

clean:
	find experiments -maxdepth 4 -type d -name target -prune -exec rm -rf {} +
	find experiments -type f -name "*.class" -delete
	rm -rf .work .venv
	find . -type d -name __pycache__ -prune -exec rm -rf {} +
