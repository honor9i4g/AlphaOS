# Makefile for the Alpha Command Center Terminal (C)
CC ?= cc
CFLAGS ?= -O2 -Wall -Wextra -std=c11
OBJS = main.o net.o io.o input.o

all: acc

acc: $(OBJS)
	$(CC) $(CFLAGS) -o $@ $(OBJS)

%.o: %.c acc.h
	$(CC) $(CFLAGS) -c -o $@ $<

clean:
	rm -f $(OBJS) acc.exe acc

.PHONY: all clean
