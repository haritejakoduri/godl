"""Runs yt-dlp or gallery-dl in the Android app. android/ytdlp.rs starts it.

Python's modules are read out of the app's package. Those that are machine
code can't be, and are among the app's libraries as libpy.<module>.so.
Each of the two is the file godl fetched, which is a zip of modules too.
"""

import marshal
import os
import shutil
import sys
import zipimport
from importlib.machinery import ExtensionFileLoader
from importlib.util import MAGIC_NUMBER, spec_from_file_location

APK = os.environ['GODL_APK']
LIBRARIES = os.environ['GODL_NATIVE_DIR']
CACHE = os.path.join(os.environ['TMPDIR'], 'python')

# Where what's kept for each package is.
kept = {}


class Native:
    """Finds the modules that are machine code."""

    @staticmethod
    def find_spec(name, path=None, target=None):
        file = f'{LIBRARIES}/libpy.{name}.so'
        if os.path.exists(file):
            return spec_from_file_location(name, file, loader=ExtensionFileLoader(name, file))


class Zip(zipimport.zipimporter):
    """Compiles each module once, and keeps that. The original does it twice, every time."""

    def get_filename(self, name):
        at = self.prefix + name.rpartition('.')[2]
        for end in '/__init__.pyc', '/__init__.py', '.pyc', '.py':
            if at + end in self._get_files():
                return f'{self.archive}/{at}{end}'
        raise zipimport.ZipImportError(f"can't find module {name!r}", name=name)

    def get_code(self, name):
        if self.get_filename(name).endswith('.pyc'):
            return super().get_code(name)
        file = os.path.join(kept[self.archive], name)
        try:
            with open(file, 'rb') as f:
                return marshal.loads(f.read())
        except (OSError, EOFError, TypeError, ValueError):
            code = super().get_code(name)
            save(file, marshal.dumps(code))
            return code


def save(file, data):
    new = f'{file}.{os.getpid()}'
    try:
        with open(new, 'wb') as f:
            f.write(data)
        os.replace(new, file)
    except OSError:
        pass  # Android can empty the cache at any time


def keep(package, name):
    """Sets where what comes from a package is kept, and drops what older ones left."""
    s = os.stat(package)
    now = f'{name}-{MAGIC_NUMBER.hex()}-{s.st_size:x}-{s.st_mtime_ns:x}'
    os.makedirs(CACHE, exist_ok=True)
    for old in os.listdir(CACHE):
        if old.startswith(f'{name}-') and old != now:
            shutil.rmtree(os.path.join(CACHE, old), ignore_errors=True)
    kept[package] = os.path.join(CACHE, now)
    os.makedirs(kept[package], exist_ok=True)


def as_file(name):
    """The path of a file of the app's package, for what can't read it there."""
    file = os.path.join(kept[APK], os.path.basename(name))
    if not os.path.exists(file):
        save(file, zipimport.zipimporter(APK).get_data(f'assets/python/{name}'))
    return file


def run():
    sys.meta_path.insert(0, Native)
    name = 'gallery-dl' if os.environ.get('GODL_RUN') == 'gallery-dl' else 'yt-dlp'
    # Through the open file, as an update may put another in its place.
    fetched = os.open(os.path.join(os.environ['GODL_DATA_DIR'], 'bin', name), os.O_RDONLY)
    program = f'/proc/self/fd/{fetched}'
    keep(APK, 'app')
    keep(program, name)
    # For ffmpeg, which fetches live streams by itself.
    os.environ['SSL_CERT_FILE'] = as_file('certifi/cacert.pem')
    sys.path_hooks.insert(0, Zip)
    sys.path_importer_cache.clear()
    sys.path.insert(0, program)
    sys.argv[0] = name
    if name == 'gallery-dl':
        import gallery_dl

        sys.exit(gallery_dl.main())
    import yt_dlp

    yt_dlp.main()
