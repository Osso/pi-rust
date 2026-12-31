"""Print the units of a cargo timing report as tab-separated lines."""
import json
import re
import sys

page = open(sys.argv[1], encoding="utf-8").read()
units = json.loads(re.search(r"const UNIT_DATA = (\[.*?\]);\n", page, re.S)[1])
for unit in units:
    print("UNIT", unit["name"], unit["target"].strip(), unit["start"], unit["duration"], sep="\t")
