mkdir d; printf "{}" >d/x.json; multiqc --version | grep -qi multiqc; printf "# id: \"t\"\n# plot_type: \"bargraph\"\ns1\t3\ns2\t4\n" >d/t_mqc.tsv; multiqc -q -o o d; [[ -s o/multiqc_report.html ]]
echo OK
