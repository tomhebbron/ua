# Benchmarks

The corpus is the one [yadf](https://github.com/jRimbault/yadf) publishes its
numbers on, made by its seeded generator, so that `ua` is not measured on
ground of its own choosing. It is 150,000 files, 27.6 GB.

```bash
git clone https://github.com/jRimbault/yadf
```

```bash
git -C yadf checkout a3d768185e0c1f2f9a8d34d6ec2e9d0880a0610a
```

```bash
python3 yadf/scripts/gen-corpus.py --out corpus --seed 42 --files 150000 --dup-ratio 0.15 --collide-prefix 0.05 --size-dist realistic
```

Then, as root for the cold run:

```bash
python3 bench.py corpus --ua ../rust/target/release/ua --cold
```

```bash
python3 bench.py corpus --ua ../rust/target/release/ua
```

The small-file corpus is the same command with
`--out small --seed 3 --files 300000 --size-dist small`.

The other programs are the released versions: `cargo install fclones yadf ddh
dupe-krill fddf`, and `jdupes` from the distribution.
