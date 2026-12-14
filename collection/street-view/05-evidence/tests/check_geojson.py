"""Optional independent check: python3 tests/check_geojson.py FILE [--ogr]"""
import collections
import csv
import json
import pathlib
import sys

root = pathlib.Path(__file__).resolve().parents[1]
with (root / 'fixtures/views.csv').open(encoding='utf-8', newline='') as f:
    views = {r['id']: r for r in csv.DictReader(f)}
with (root / 'fixtures/pairs.csv').open(encoding='utf-8', newline='') as f:
    pairs = {(r['id_a'], r['id_b']): r for r in csv.DictReader(f)}
with open(sys.argv[1], encoding='utf-8') as f:
    data = json.load(f)
assert data['type'] == 'FeatureCollection'
features = data['features']
assert len(features) == len(views) + len(pairs) == 10


def coords(i):
    return [float(views[i]['lon']), float(views[i]['lat'])]


for feat in features[:len(views)]:
    p = feat['properties']
    i = p['id']
    assert p['kind'] == 'observation' and p['date'] == views[i]['date']
    assert p['year'] == int(p['date'][:4])
    assert p['heading'] == (float(views[i]['heading']) if views[i]['heading'] else None)
    assert feat['geometry'] == {'type': 'Point', 'coordinates': coords(i)}
assert [f['properties']['id'] for f in features[:len(views)]] == sorted(views)

for feat, (a, b) in zip(features[len(views):], sorted(pairs)):
    p, g = feat['properties'], feat['geometry']
    assert p['kind'] == 'pair'
    for field, value in pairs[a, b].items():
        if field not in ('id_a', 'id_b', 'missing_heading'):
            value = float(value) if value else None
        assert p[field] == value
    assert g['coordinates'] == [coords(a), coords(b)]
    assert g['type'] == ('LineString' if b == 'city-b' else 'MultiPoint')
    if b == 'west-2024':
        assert p['display'] == 'longitude_wrap'
print('JSON: 7 observations + 3 pairs, every coordinate and matcher field verified')

if '--ogr' in sys.argv:
    from osgeo import ogr, gdal
    ogr.UseExceptions()
    ds = ogr.Open(sys.argv[1])
    layer = ds.GetLayer(0)
    assert layer.GetSpatialRef().GetAuthorityCode(None) == '4326'
    counts = collections.Counter(f.GetGeometryRef().GetGeometryName() for f in layer)
    assert counts == {'POINT': 7, 'LINESTRING': 1, 'MULTIPOINT': 2}
    print('GDAL', gdal.VersionInfo('RELEASE_NAME'), 'EPSG:4326', dict(counts))
