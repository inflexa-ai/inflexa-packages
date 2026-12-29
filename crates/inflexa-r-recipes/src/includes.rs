//! The system libraries that the C and C++ files of a source archive use.

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::Path;
use std::sync::OnceLock;

use regex::bytes::Regex;

/// The part of one file that the scan reads.
const MAX_SCANNED_BYTES: u64 = 4 * 1024 * 1024;

const EXTENSIONS: [&str; 9] = ["C", "c", "cc", "cpp", "cxx", "h", "hh", "hpp", "hxx"];

static INCLUDE: OnceLock<Regex> = OnceLock::new();

/// The headers of the libraries of `sysreqs`, as an `#include` names them. A name with a `/` or a `_`
/// at its end is each header that starts with it. The origin of the names is the file lists of the
/// conda-forge packages of `COUNTERPARTS`, on 2026-12-28. No name comes from the data of
/// r-universe, whose terms nobody states.
///
/// A header that an R package gives through `LinkingTo` is not here, because a second copy of its
/// library can go into the build: `absl/` (`abseil`), `hdf5.h` (`Rhdf5lib`), `cholmod.h` (`Matrix`),
/// `google/protobuf/` (`RProtoBufLib`), `libdeflate.h` (`libdeflate`), `nlopt.h` (`nloptr`),
/// `boost/`, `Eigen/`, and `tbb/`. `RcppGSL` has only headers and links no GSL of its own. `gsl/gsl`
/// is a C++ library of Microsoft. `mpi.h` is not here, because packages include it in optional code
/// (`bcf`, `BioCro`). `ql/` is not here, because conda-forge has `quantlib` for linux-64 only: an
/// include in optional code then stops the install.
pub(crate) static HEADERS: &[(&str, &[&str])] = &[
    ("apparmor", &["sys/apparmor.h"]),
    ("arpack", &["arpack/"]),
    ("berkeleydb", &["db_cxx.h"]),
    ("blosc", &["blosc.h"]),
    ("cairo", &["cairo.h", "cairo/"]),
    ("coin-or-clp", &["ClpSimplex.hpp", "Clp_C_Interface.h"]),
    ("expat", &["expat.h"]),
    ("faiss", &["faiss/"]),
    ("fftw3", &["fftw3.h"]),
    ("flint", &["flint/"]),
    ("fluidsynth", &["fluidsynth.h"]),
    ("fontconfig", &["fontconfig/"]),
    ("freetype", &["ft2build.h"]),
    ("fribidi", &["fribidi.h", "fribidi/"]),
    (
        "gdal",
        &["gdal.h", "gdal_priv.h", "ogr_spatialref.h", "ogrsf_frmts.h"],
    ),
    ("geos", &["geos_c.h"]),
    ("glib", &["gio/", "glib-object.h", "glib.h"]),
    ("glpk", &["glpk.h"]),
    ("glu", &["GL/glu.h"]),
    ("gmp", &["gmp.h", "gmpxx.h"]),
    ("gpgme", &["gpgme.h"]),
    ("grpcpp", &["grpc/", "grpcpp/"]),
    ("gsl", &["RcppGSL.h", "RcppGSLForward.h", "gsl/gsl_"]),
    ("harfbuzz", &["hb.h"]),
    ("hiredis", &["hiredis/"]),
    ("hwloc", &["hwloc.h"]),
    ("imagemagick", &["Magick++.h"]),
    ("jansson", &["jansson.h"]),
    ("leptonica", &["allheaders.h", "leptonica/"]),
    ("libarchive", &["archive.h", "archive_entry.h"]),
    (
        "libavfilter",
        &["libavcodec/", "libavfilter/", "libavformat/"],
    ),
    ("libavif", &["avif/"]),
    ("libbz2", &["bzlib.h"]),
    ("libcurl", &["curl/"]),
    ("libgit2", &["git2.h"]),
    ("libicu", &["unicode/"]),
    ("libidn2", &["idn2.h"]),
    ("libjpeg", &["jpeglib.h", "turbojpeg.h"]),
    ("libjq", &["jq.h"]),
    // The `libhts.a` of `Rhtslib` needs `liblzma`.
    ("liblzma", &["htslib/", "lzma.h"]),
    ("libmagic", &["magic.h"]),
    ("libmysqlclient", &["mysql.h", "mysql/"]),
    ("libpng", &["png.h"]),
    ("librsvg2", &["librsvg/"]),
    ("libsecret", &["libsecret/"]),
    ("libsndfile", &["sndfile.h"]),
    ("libsodium", &["sodium.h"]),
    ("libssh", &["libssh/"]),
    ("libssh2", &["libssh2.h"]),
    ("libtiff", &["tiffio.h"]),
    ("libunwind", &["libunwind.h"]),
    ("libuv", &["uv.h"]),
    ("libwebp", &["webp/"]),
    ("libxcrypt", &["crypt.h"]),
    ("libxml2", &["libxml/"]),
    ("libxslt", &["libxslt/"]),
    ("libzstd", &["zstd.h"]),
    ("lz4", &["lz4.h", "lz4frame.h"]),
    ("mbedtls", &["mbedtls/"]),
    ("mpfr", &["mpfr.h"]),
    ("ncurses", &["curses.h", "ncurses.h"]),
    ("netcdf4", &["netcdf.h"]),
    ("odbc", &["sql.h", "sqlext.h"]),
    ("openbabel", &["openbabel/"]),
    ("opencl", &["CL/"]),
    ("opencv", &["opencv2/"]),
    ("opengl", &["GL/gl.h"]),
    ("openjpeg", &["openjpeg.h"]),
    ("openssl", &["openssl/"]),
    ("pango", &["pango/"]),
    ("pari-gp", &["pari/"]),
    ("pcre2", &["pcre2.h"]),
    ("poppler", &["poppler-document.h", "poppler/"]),
    ("postgresql", &["libpq-fe.h"]),
    ("proj", &["proj.h"]),
    ("readline", &["readline/"]),
    ("sasl", &["sasl/"]),
    ("sdl2", &["SDL2/"]),
    ("sdl3", &["SDL3/"]),
    ("sqlite3", &["sqlite3.h"]),
    ("suitesparse", &["umfpack.h"]),
    ("tesseract", &["tesseract/"]),
    ("udunits2", &["udunits2.h"]),
    ("x11", &["X11/"]),
    ("xft", &["X11/Xft/"]),
    ("z3", &["z3++.h", "z3.h"]),
    ("zeromq", &["zmq.h"]),
];

/// The names of `HEADERS` whose library does not have the header: another package has it, and a source
/// that includes it links the library. Thus the library does not repair a build that lacks the header.
const OF_ANOTHER_PACKAGE: [&str; 4] = ["RcppGSL.h", "RcppGSLForward.h", "X11/", "htslib/"];

/// More headers of the libraries, only for a build that lacks one. No R package gives the header to such
/// a build, thus the reasons of `HEADERS` against a name do not count here. The origin is the file lists
/// of the conda-forge packages on 2026-12-29.
static ONLY_FOR_A_REPAIR: &[(&str, &[&str])] = &[
    ("Abseil", &["absl/"]),
    ("QuantLib", &["ql/"]),
    ("boost", &["boost/"]),
    ("eigen", &["Eigen/", "unsupported/Eigen/"]),
    ("gtk", &["gtk/"]),
    ("hdf5", &["H5Cpp.h", "hdf5.h", "hdf5_hl.h"]),
    ("libdeflate", &["libdeflate.h"]),
    ("libprotobuf", &["google/protobuf/"]),
    ("nlopt", &["nlopt.h", "nlopt.hpp"]),
    ("openmpi", &["mpi.h"]),
    (
        "suitesparse",
        &["SuiteSparse_config.h", "cholmod.h", "klu.h"],
    ),
    (
        "x11",
        &[
            "X11/X.h",
            "X11/XKBlib.h",
            "X11/Xatom.h",
            "X11/Xlib.h",
            "X11/Xresource.h",
            "X11/Xutil.h",
            "X11/cursorfont.h",
            "X11/keysym.h",
        ],
    ),
    ("zlib", &["zlib.h"]),
];

/// The headers that the library `rule` has.
pub(crate) fn headers_of(rule: &str) -> impl Iterator<Item = &'static str> {
    let tables = HEADERS.iter().chain(ONLY_FOR_A_REPAIR);
    tables
        .filter(move |(library, _)| *library == rule)
        .flat_map(|(_, headers)| *headers)
        .copied()
        .filter(|header| !OF_ANOTHER_PACKAGE.contains(header))
}

/// The headers of `HEADERS` that an archive includes and that it has. The table is their bound.
#[derive(Debug, Default)]
pub(crate) struct Includes {
    used: BTreeSet<&'static str>,
    own: BTreeSet<&'static str>,
    buffer: Vec<u8>,
}

fn is_start(header: &str) -> bool {
    header.ends_with(['/', '_'])
}

/// Whether `path` is `header` in some folder.
fn is_in(path: &str, header: &str) -> bool {
    let mut starts = path.match_indices(header).map(|(start, _)| start);
    starts.any(|start| {
        let is_whole = start == 0 || path.as_bytes()[start - 1] == b'/';
        is_whole && (is_start(header) || start + header.len() == path.len())
    })
}

fn headers() -> impl Iterator<Item = &'static str> {
    HEADERS.iter().flat_map(|(_, headers)| *headers).copied()
}

impl Includes {
    /// Read the entry `path` of the package directory, a regular file.
    pub(crate) fn read(&mut self, path: &str, file: impl Read) -> io::Result<()> {
        let extension = Path::new(path).extension().and_then(|of| of.to_str());
        if !extension.is_some_and(|of| EXTENSIONS.contains(&of)) {
            return Ok(());
        }
        self.own
            .extend(headers().filter(|header| is_in(path, header)));
        if !path.starts_with("src/") {
            return Ok(());
        }
        self.buffer.clear();
        file.take(MAX_SCANNED_BYTES).read_to_end(&mut self.buffer)?;
        let include = INCLUDE.get_or_init(|| {
            Regex::new(r#"(?m)^[ \t]*#[ \t]*include[ \t]*[<"]([^<>"\n]+)"#)
                .expect("the pattern compiles")
        });
        for name in include.captures_iter(&self.buffer) {
            self.used.extend(headers().filter(|header| {
                let header_bytes = header.as_bytes();
                name[1] == *header_bytes || is_start(header) && name[1].starts_with(header_bytes)
            }));
        }
        Ok(())
    }

    /// The rules of the libraries that the archive uses and does not have.
    pub(crate) fn libraries(&self) -> BTreeSet<&'static str> {
        HEADERS
            .iter()
            .filter(|(_, of)| {
                let mut of = of.iter();
                of.any(|header| self.used.contains(header) && !self.own.contains(header))
            })
            .map(|(library, _)| *library)
            .collect()
    }
}
