"""Summarize a gate run in OUT: base-<map>.log vs cand-<map>.log (a -r2 rerun wins).

Exit 0 = pass so far, 1 = cumulative cand udons < 99.5 % of base, 2 = brand loss on a map.
Usage: python -I tools/bench/gatesum.py OUT
       python -I tools/bench/gatesum.py --check LOG MAP   (exit 0 if LOG has a result row for MAP, else 1)
"""
import glob, os, re, sys

UDON_FLOOR = 0.995

def parse(path, mp):
    """(unique, daily, udons) from the bench result row, or None while unfinished."""
    if not os.path.exists(path):
        return None
    with open(path, encoding='utf-8', errors='replace') as fh:
        text = fh.read()
    m = re.search(r'^' + re.escape(mp) + r'\s+\|.*$', text, re.M)
    if not m:
        return None
    f = [x.strip() for x in m.group(0).split('|')]
    return int(f[4].split('/')[0]), int(f[5].split('/')[0]), int(f[7])

def latest(out, side, mp):
    r2 = os.path.join(out, f'{side}-{mp}-r2.log')
    return r2 if os.path.exists(r2) else os.path.join(out, f'{side}-{mp}.log')

def main(out):
    firsts = [p for p in glob.glob(os.path.join(out, 'cand-*.log')) if not p.endswith('-r2.log')]
    order = [re.match(r'cand-(.+)\.log$', os.path.basename(p)).group(1)
             for p in sorted(firsts, key=os.path.getmtime)]
    tot_b = tot_c = 0
    lost = []
    for mp in order:
        b, c = parse(latest(out, 'base', mp), mp), parse(latest(out, 'cand', mp), mp)
        if b is None or c is None:
            continue
        tot_b += b[2]; tot_c += c[2]
        flag = ''
        if c[0] < b[0] or c[1] < b[1]:
            lost.append(mp); flag = '  BRAND LOSS'
        print(f'{mp:14} base {b[0]:3}/{b[1]:4}/{b[2]:5}  cand {c[0]:3}/{c[1]:4}/{c[2]:5}  d={c[2]-b[2]:+d}{flag}')
    print(f'TOTAL udons base={tot_b} cand={tot_c} diff={tot_c-tot_b:+d}')
    if lost:
        print('lost brands on: ' + ' '.join(lost)); return 2
    if tot_b and tot_c < tot_b * UDON_FLOOR:
        return 1
    return 0

if __name__ == '__main__':
    if sys.argv[1] == '--check':
        sys.exit(0 if parse(sys.argv[2], sys.argv[3]) else 1)
    sys.exit(main(sys.argv[1]))
