sam() { printf "r%d\t0\tc1\t%d\t60\t%s\t*\t0\t0\t*\t*\tNH:i:1%b\n" "$i" "$1" "$2" "$3"; }
{
  printf "@HD\tVN:1.6\tSO:coordinate\n@SQ\tSN:c1\tLN:20000\n"
  for i in $(seq 0 299); do sam $((1000 + i)) 100M ""; done
  for i in $(seq 301 399); do sam $((1000 + i)) "$((400 - i))M200N$((i - 300))M" "\tXS:A:+"; done
  for i in $(seq 0 299); do sam $((1600 + i)) 100M ""; done
} >a.sam
stringtie a.sam -o o.gtf
[[ "$(awk -F'\t' '$3 == "exon"' o.gtf | wc -l)" -eq 2 ]]
echo OK
