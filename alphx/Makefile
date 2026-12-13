# AlphaOS .alphx system
#   axb  = Alpha eXecutable Builder (build-time): C source -> .alphx app
#   ars  = Alpha Runtime Service (run-time): loads/runs .alphx apps (like a DLL loader)
CC ?= gcc
APPS = acc aect sample

all: axb ars $(APPS:%=%.alphx)

# Build the runtime tool itself (host-side native binary, via gcc).
ars: ars.c alphx.h
	$(CC) -O2 -Wall -o $@ ars.c

# Build the builder tool itself (host-side native binary, via gcc).
axb: axb.c alphx.h
	$(CC) -O2 -Wall -o $@ axb.c

# Each .alphx app is built by axb from apps/<name>.c.
%.alphx: apps/%.c axb alphx.h
	./axb $< $@

run-acc: all
	./ars acc.alphx
run-aect: all
	./ars aect.alphx
run-sample: all
	./ars sample.alphx

# Bootstrap from scratch: build just the two tools.
tools: axb ars
	@echo "built axb (builder) and ars (runtime)"

new: axb
	./newapp.sh $(name)

clean:
	rm -f axb ars *.alphx /tmp/axb_*.elf /tmp/axb_*.bin

.PHONY: all tools run-acc run-aect run-sample new clean
