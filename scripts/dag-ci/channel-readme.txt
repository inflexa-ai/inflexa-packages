Inflexa package channel
=======================

This channel holds conda packages. Each package has its own license.

Source of a package
-------------------
The source of a package is next to the package. In the URL of the package,
replace ".conda" with ".source.tar.gz":

  <channel>/noarch/<name>-<version>-<build>.conda
  <channel>/noarch/<name>-<version>-<build>.source.tar.gz

The same rule applies to "linux-64" and "linux-aarch64". The source is the
archive of the authors, without a change. For a package from a git repository,
the source holds each file of the commit from which the package comes.

Recipe and patches
------------------
The build instructions and the patches are in the package, in the folder
"info/recipe/".

License
-------
The license texts are in the package, in the folder "info/licenses/". The file
"info/about.json" names the license.

How to open a package
---------------------
A ".conda" file is a zip archive. The file "info-*.tar.zst" in it holds the
folder "info/":

  unzip <name>-<version>-<build>.conda
  tar --zstd -xf info-<name>-<version>-<build>.tar.zst

The code that makes this channel is at
https://github.com/inflexa-ai/inflexa-packages
