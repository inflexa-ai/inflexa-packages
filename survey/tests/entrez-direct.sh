printf "<A><B>x</B></A>" | xtract -pattern A -element B | grep -qx x
echo OK
