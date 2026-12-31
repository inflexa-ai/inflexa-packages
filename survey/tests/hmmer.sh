printf "# STOCKHOLM 1.0\n\na MKTAYIAKQRQISFVKSHFSRQ\nb MKTAYIAKQRQISFVKAHFSRQ\nc MRTAYIAKQRNISFVKSHFSRQ\n//\n" > a.sto; hmmbuild a.hmm a.sto >/dev/null; printf ">t\nGGGMKTAYIAKQRQISFVKSHFSRQGGG\n" > t.fa; hmmsearch --tblout o a.hmm t.fa >/dev/null; grep -q "^t " o
echo OK
