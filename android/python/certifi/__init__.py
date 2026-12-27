"""In place of certifi's own code, which would write the file out on every run."""

import launch


def where():
    return launch.as_file('certifi/cacert.pem')


def contents():
    with open(where(), encoding='ascii') as f:
        return f.read()
