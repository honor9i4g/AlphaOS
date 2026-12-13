# AlphaOS .alphx system
#   axb  = Alpha eXecutable Builder (POSIX shell script, OS tool, uses gcc/objcopy)
#   ars  = Alpha Runtime Service (native binary, runtime only — loads .alphx apps)
CC ?= gcc
APPS = acc aect sample

all: ars $(APPS:%=%.alphx)

# ars is the only native tool (runtime, built with gcc)
ars: ars.c alphx.h
	$(CC) -O2 -Wall -o $@ ars.c

# axb is a shell script — just ensure it is executable
axb:
	chmod +x axb

# each .alphx app is built by the axb shell script from apps/<name>.c
%.alphx: apps/%.c alphx.h axb
	sh ./axb $< $@

run-acc: all
	./ars acc.alphx
run-aect: all
	./ars aect.alphx
run-sample: all
	./ars sample.alphx

tools: ars axb
	@echo "ars (runtime) + axb (builder script) ready"

new: axb
	./newapp.sh $(name)

clean:
	rm -f ars *.alphx /tmp/axb_* 2>/dev/null || true

.PHONY: all tools run-acc run-aect run-sample new clean
