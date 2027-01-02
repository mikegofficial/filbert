# Fedora COPR SRPM builder (`dnf copr enable mikegofficial/filbert`)
# Vendors Cargo dependencies while network access is available during SRPM creation
# so COPR's network-isolated mock RPM build succeeds offline with `--locked --offline`.

SPEC ?= packaging/filbert.spec
outdir ?= .

.PHONY: srpm
srpm:
	@command -v cargo >/dev/null 2>&1 || dnf install -y cargo rust rpm-build git tar
	@VER=$$(awk '/^Version:/ { print $$2 }' $(SPEC)); \
	WORK=$$(mktemp -d); \
	STAGE="$$WORK/filbert-$$VER"; \
	mkdir -p "$$STAGE/.cargo"; \
	git archive --format=tar HEAD | tar -x -C "$$STAGE"; \
	(cd "$$STAGE" && cargo vendor --locked vendor > .cargo/config.toml); \
	tar -C "$$WORK" -czf "$$WORK/filbert-$$VER.tar.gz" "filbert-$$VER"; \
	rpmbuild -bs "$(SPEC)" \
		--define "_sourcedir $$WORK" \
		--define "_srcrpmdir $(outdir)"; \
	rm -rf "$$WORK"
