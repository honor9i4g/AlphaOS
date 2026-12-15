# .alphx — Alpha Executable app format

Two separate tools:

| Tool | Role | Form |
|---|---|---|
| `axb` | **Alpha eXecutable Builder** — builds `.alphx` apps from C source using system tools/calls | POSIX shell script (NOT an ELF) |
| `ars` | **Alpha Runtime Service** — loads and runs `.alphx` apps | native binary (runtime, like a DLL loader) |

`.alphx` is NOT ELF and NOT a kernel module. Apps are flat userspace binaries
that contact the kernel through the runtime's `kcmd` command channel. Terminals
(acc, aect) are normal `.alphx` apps too.

**Runtime scope:** QEMU is the only OS runtime. These tools run on the host
build/test bench only; the live OS terminal is the in-kernel ACC console inside
the VM (`-serial stdio`). Do not open a WSL `ars` terminal to operate the OS.

## Files
- `alphx.h` — format + runtime API
- `axb` — builder **shell script** (uses `gcc`, `objcopy`, shell `printf`; not an ELF)
- `ars.c` / `ars` — runtime source/binary (the only gcc-built tool)
- `apps/*.c` — app sources (acc, aect, sample, template)
- `newapp.sh` — one-command app creator
- `acc.alphx`, `aect.alphx`, `sample.alphx` — built apps

## How do people build `ars` (and `axb`)?

`ars` is a **host-side native tool** built with the system C compiler (gcc in
WSL). It is NOT a `.alphx` app — it is the runtime that runs `.alphx` apps:

```bash
cd /mnt/c/Users/ITO-ICI-2/Downloads/AlphaOS/alphx
make ars            # build just the runtime
make                # build runtime + all apps
```

`axb` is **not compiled**. It is a POSIX shell script that uses the OS's system
tools (which are invoked through system calls) to build an `.alphx`:
1. `gcc` compiles the C source to a flat-address ELF (temporary)
2. `objcopy` converts it to a flat binary
3. shell `printf` writes the 64-byte `.alphx` header, then appends the blob

There is no `axb.c` and no ELF named `axb` — just the script.

- `make tools` — ensure `ars` + `axb` are ready
- `make clean` — remove built runtime and apps (the script stays)

Requirements: gcc + binutils (objcopy) in WSL Ubuntu. No other dependencies.

## Runtime environment
`ars` connects the kernel command channel to QEMU serial:
`ALPHX_HOST` (default `172.27.192.1`), `ALPHX_PORT` (default `1235`).
Start QEMU (Windows) with `-serial tcp:127.0.0.1:1235,server` (loopback only —
never `0.0.0.0`, which exposes the console without transport authentication).

## Make your own app
```bash
./newapp.sh hello       # creates apps/hello.c + hello.alphx (via axb)
./ars hello.alphx       # runs it via the ars runtime
```

Manual:
```bash
./axb apps/myapp.c myapp.alphx    # build with axb (shell script)
./ars myapp.alphx                 # run with ars
```

## App rules
- Include `../alphx.h`
- Define `void _start(const ars_api_t *api, char **argv, int argc)`
- Use only `api` functions (no libc, no syscalls)
- Kernel access: `api->kcmd_open/send/recv/close`
- Output: `api->puts/putc`; exit: `api->exit(code)`
