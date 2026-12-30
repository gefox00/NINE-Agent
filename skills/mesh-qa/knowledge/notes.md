# Mesh QA Knowledge

- Verified on BAB and sand3d exports with welded vertex manifold inspection.
- Raw GLB import inflates non-manifold counts via UV/normal seam splits;
  weld at `dist=1e-5` before reporting.
- World dimensions must come from `bound_box @ matrix_world`.
- Visual claims require an actually-loaded VLM; otherwise report
  `evaluated: false`.
