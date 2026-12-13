# .alphx — Alpha Executable app format

Two separate tools:

| Tool | Role | Like |
|---|---|---|
| `axb` | **Alpha eXecutable Builder** — builds `.alphx` apps from C source | compiler/linker (build-time) |
| `ars` | **Alpha Runtime Service** — loads and runs `.alphx` apps | a DLL/runtime loader (run-time) |

`.alphx` is NOT ELF and NOT a kernel module. Apps are flat userspace binaries
that contact the kernel through the runtime's `kcmd` command channel. Terminals
(acc, aect) are normal `.alphx` apps too.

## Files
- `alphx.h` — format + runtime API
- `axb.c` / `axb` — builder source/binary
- `ars.c` / `ars` — runtime source/binary
- `apps/*.c` — app sources (acc, aect, sample, template)
- `newapp.sh` — one-command app creator
- `acc.alphx`, `aect.alphx`, `sample.alphx` — built apps

## How do people build `ars` (and `axb`)?

`ars` and `axb` are **host-side native tools** built with the system C compiler
(gcc in WSL). They are NOT `.alphx` apps — they are the tools that run/build
`.alphx` apps. To bootstrap from a fresh checkout:

```bash
cd /mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/alphx
make tools        # builds axb (builder) and ars (runtime) only
```

Or build everything (tools + apps):

```bash
make
```

- `make ars` — rebuild just the runtime
- `make axb` — rebuild just the builder
- `make clean` — remove all built tools and apps

Requirements: gcc + binutils (objcopy) in WSL Ubuntu. No other dependencies.

## Runtime environment
`ars` connects the kernel command channel to QEMU serial:
`ALPHX_HOST` (default `172.27.192.1`), `ALPHX_PORT` (default `1235`).
Start QEMU (Windows) with `-serial tcp:0.0.0.0:1235,server`.

## Make your own app
```bash
./newapp.sh hello       # creates apps/hello.c + hello.alphx (via axb)
./ars hello.alphx       # runs it via the ars runtime
```

Manual:
```bash
./axb apps/myapp.c myapp.alphx    # build with axb
./ars myapp.alphx                 # run with ars
```

## App rules
- Include `../alphx.h`
- Define `void _start(const ars_api_t *api, char **argv, int argc)`
- Use only `api` functions (no libc, no syscalls)
- Kernel access: `api->kcmd_open/send/recv/close`
- Output: `api->puts/putc`; exit: `api->exit(code)`

## Runtime environment
`ars` connects the kernel command channel to QEMU serial:
`ALPHX_HOST` (default `172.27.192.1`), `ALPHX_PORT` (default `1235`).
Start QEMU (Windows) with `-serial tcp:0.0.0.0:1235,server`.
