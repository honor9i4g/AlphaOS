import os, sys

repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
tsv = os.path.join(repo, 'tools', 'aos_commands.tsv')
dst = os.path.join(repo, 'apps', 'acc', 'cmdnames.h')
rows = [l.rstrip('\n').split('\t') for l in open(tsv, encoding='utf-8') if l.strip()]
out = [
    '/* Generated from tools/aos_commands.tsv - custom AlphaOS command names. */',
    '#ifndef ACC_CMDNAMES_H',
    '#define ACC_CMDNAMES_H',
    'static const struct { const char *name; const char *maps_to; } AOS_CMD_NAMES[] = {',
]
for name, mapped in rows:
    out.append('    {"' + name + '", "' + mapped + '"},')
out += ['};', '#define AOS_CMD_NAME_COUNT ' + str(len(rows)), '#endif']
open(dst, 'w', encoding='utf-8').write('\n'.join(out) + '\n')
print('generated', len(rows), 'C entries')
