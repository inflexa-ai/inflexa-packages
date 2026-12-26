.PHONY: all one two three
all: one two three
one two three:
	mkdir -p started && touch started/$@
	for _ in $$(seq 100); do [ "$$(ls started | wc -l)" -lt 3 ] || exit 0; sleep 0.2; done; exit 1
