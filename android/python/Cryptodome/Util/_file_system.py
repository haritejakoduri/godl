"""In place of Cryptodome's own: its small libraries are one here."""

import os


def pycryptodome_filename(dir_comps, filename):
    return os.path.join(os.environ['GODL_NATIVE_DIR'], 'libcryptodome.so')
