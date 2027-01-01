# ua

Find identical files, quickly and carefully. The name is from the Hungarian
*ugyanaz*, "the same".

```bash
ua -r ~/Pictures
```

* **Documentation and benchmarks:** the [website](docs/index.html), published at
  <https://tomhebbron.github.io/ua/> once GitHub Pages is enabled
* **Source:** [`rust/`](rust/), with its [README](rust/README.md)
* **Benchmark method:** [`bench/`](bench/)

## Lineage

1. **2007.** Istvan T. Hernadvolgyi wrote `ua` and `kua` in C++ at EU.EDGE LLC.
2. **Fork.** This repository is a fork of [`euedge/ua`](https://github.com/euedge/ua).
3. **Rewrite.** `ua` 2 is a rewrite in Rust, aiming to be as fast as the
   hardware allows and reliable enough to trust with your files. It keeps the
   original's command line and output.

Ideas in it come from [yadf](https://github.com/jRimbault/yadf) by Jacques
Rimbault and [fclones](https://github.com/pkolaczk/fclones) by Piotr
Kołaczkowski. The code is its own.

The original C++ is kept in the top directory ([`README`](README) describes it).
It has known bugs that `ua` 2 fixes, so use `ua` 2.

## Licence

Mozilla Public License 1.1, or alternatively the GNU GPL, as the original.
