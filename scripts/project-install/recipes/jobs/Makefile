.PHONY: all $(targets)
all: $(targets)
$(targets):
	touch started/$@
	for _ in $$(seq 100); do [ "$$(ls started | wc -l)" -lt "$(CPU_COUNT)" ] || exit 0; sleep 0.2; done; exit 1
