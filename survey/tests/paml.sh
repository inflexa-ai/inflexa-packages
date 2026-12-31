command -v codeml yn00 >/dev/null; printf " 2 12\na\nATGGCTAAAGGG\nb\nATGGCCAAAGGA\n" >a.phy; printf "seqfile = a.phy\noutfile = o\nicode = 0\nweighting = 0\ncommonf3x4 = 0\n" >yn00.ctl; yn00 >/dev/null; grep -q "dN/dS\|omega" o
echo OK
