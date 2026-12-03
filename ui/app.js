(() => {
  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;
  const { getCurrentWindow } = window.__TAURI__.window;

  window.addEventListener("error", (e) => {
    const vt = document.getElementById("view-title");
    if (vt) vt.textContent = `JS error: ${e.message}`;
  });

  const MONTH_NAMES = [
    "", "Januar", "Februar", "März", "April", "Mai", "Juni",
    "Juli", "August", "September", "Oktober", "November", "Dezember"
  ];

  const state = {
    filter: {
      year: null,
      month: null,
      folder_rel: null,
      search: "",
      favorites_only: false,
      tag: null,
      album_id: null,
      sort_asc: false,
    },
    activeKey: "all",
    photos: [],
    allTags: [],
    albums: [],
    roots: [],
    selectedIds: new Set(),
    lastSelectedIdx: -1,
    pendingAlbumPhotoIds: null,
    expandedYears: new Set(),
    didAutoExpandYear: false,
    stickyFav: false,
    lightboxIndex: -1,
    slideshowTimer: null,
    pipetteMode: false,
    wbBase: { r: 1, g: 1, b: 1 },
  };

  const el = (id) => document.getElementById(id);

  function photoUrl(kind, id) {
    const isWin = navigator.userAgent.includes("Windows");
    return isWin
      ? `http://photo.localhost/${kind}/${id}`
      : `photo://localhost/${kind}/${id}`;
  }

  // Custom dark window controls
  const appWin = getCurrentWindow();
  el("win-min").onclick = () => appWin.minimize();
  el("win-max").onclick = () => appWin.toggleMaximize();
  el("win-close").onclick = () => appWin.close();

  // Thumbnail size slider (persisted in localStorage)
  const savedThumbSize = Number(localStorage.getItem("fotokiste.thumbSize")) || 175;
  function applyThumbSize(px) {
    const clamped = Math.max(100, Math.min(260, Number(px) || 175));
    document.documentElement.style.setProperty("--thumb-size", `${clamped}px`);
    el("thumb-size").value = String(clamped);
    el("thumb-size-val").textContent = `${clamped} px`;
    localStorage.setItem("fotokiste.thumbSize", String(clamped));
  }
  applyThumbSize(savedThumbSize);
  el("thumb-size").addEventListener("input", (e) => applyThumbSize(e.target.value));

  // Sort toggle
  function updateSortButton() {
    el("btn-sort").textContent = state.filter.sort_asc ? "↑ Älteste" : "↓ Neueste";
  }
  el("btn-sort").onclick = () => {
    state.filter.sort_asc = !state.filter.sort_asc;
    updateSortButton();
    loadPhotos();
  };
  updateSortButton();

  // SVG White-Balance Filter Helpers
  function hasWbOffset(r, g, b) {
    return Math.abs(r - 1) > 0.015 || Math.abs(g - 1) > 0.015 || Math.abs(b - 1) > 0.015;
  }

  function ensureWbFilter(id, r, g, b) {
    if (!hasWbOffset(r, g, b)) return "";
    const defs = el("wb-defs");
    const fid = `wb-p-${id}`;
    let filterEl = document.getElementById(fid);
    if (!filterEl) {
      filterEl = document.createElementNS("http://www.w3.org/2000/svg", "filter");
      filterEl.setAttribute("id", fid);
      filterEl.setAttribute("color-interpolation-filters", "sRGB");
      const mat = document.createElementNS("http://www.w3.org/2000/svg", "feColorMatrix");
      mat.setAttribute("type", "matrix");
      filterEl.appendChild(mat);
      defs.appendChild(filterEl);
    }
    const matrix = `${r.toFixed(4)} 0 0 0 0  0 ${g.toFixed(4)} 0 0 0  0 0 ${b.toFixed(4)} 0 0  0 0 0 1 0`;
    filterEl.firstChild.setAttribute("values", matrix);
    return `url(#${fid})`;
  }

  function updateTagDatalist() {
    const dl = el("tag-suggestions");
    dl.innerHTML = "";
    for (const t of state.allTags) {
      const opt = document.createElement("option");
      opt.value = t.name;
      dl.appendChild(opt);
    }
  }

  function updateSelectionUI() {
    const count = state.selectedIds.size;
    const clearBtn = el("btn-clear-sel");
    if (count > 0) {
      clearBtn.classList.remove("hidden");
      el("status-text").textContent = `${count} ${count === 1 ? "Foto" : "Fotos"} ausgewählt (Ziehen auf Album oder Rechtsklick)`;
    } else {
      clearBtn.classList.add("hidden");
      const photoWord = state.photos.length === 1 ? "Foto" : "Fotos";
      el("status-text").textContent = `${el("view-title").textContent} · ${state.photos.length} ${photoWord}`;
    }
    document.querySelectorAll(".photo-card").forEach((card) => {
      const id = Number(card.dataset.photoId);
      const isSel = state.selectedIds.has(id);
      card.classList.toggle("selected", isSel);
      const chk = card.querySelector(".card-check");
      if (chk) chk.textContent = isSel ? "✓" : "";
    });
  }

  function clearSelection() {
    if (state.selectedIds.size === 0) return;
    state.selectedIds.clear();
    state.lastSelectedIdx = -1;
    updateSelectionUI();
  }

  el("btn-clear-sel").onclick = clearSelection;

  function toggleSelectionAt(idx, { range = false, forceSelect = false } = {}) {
    const p = state.photos[idx];
    if (!p) return;
    if (range && state.lastSelectedIdx >= 0 && state.lastSelectedIdx < state.photos.length) {
      const from = Math.min(state.lastSelectedIdx, idx);
      const to = Math.max(state.lastSelectedIdx, idx);
      for (let i = from; i <= to; i++) {
        state.selectedIds.add(state.photos[i].id);
      }
    } else if (forceSelect) {
      state.selectedIds.add(p.id);
    } else if (state.selectedIds.has(p.id)) {
      state.selectedIds.delete(p.id);
    } else {
      state.selectedIds.add(p.id);
    }
    state.lastSelectedIdx = idx;
    updateSelectionUI();
  }

  async function addIdsToAlbum(albumId, photoIds) {
    if (!photoIds.length) return;
    await invoke("add_photos_to_album", { albumId, photoIds });
    await refreshSidebar();
    const alb = state.albums.find((a) => a.id === albumId);
    el("status-text").textContent = `${photoIds.length} ${photoIds.length === 1 ? "Foto" : "Fotos"} zu „${alb?.name ?? "Album"}“ hinzugefügt`;
    if (state.filter.album_id === albumId) {
      await loadPhotos();
    }
  }

  async function refreshSidebar() {
    const tree = await invoke("get_sidebar_tree");
    el("count-all").textContent = tree.total;
    el("count-favs").textContent = tree.favorites ?? 0;
    state.allTags = tree.tags || [];
    state.albums = tree.albums || [];
    state.roots = tree.roots || [];
    updateTagDatalist();
    if (!el("folder-modal").classList.contains("hidden")) {
      renderFolderManager();
    }

    el("nav-all").classList.toggle("active", state.activeKey === "all");
    el("nav-favs").classList.toggle("active", state.activeKey === "favs");

    // Years & Months
    const yearsTree = el("years-tree");
    yearsTree.innerHTML = "";
    if (!state.didAutoExpandYear && tree.years.length > 0) {
      state.expandedYears.add(tree.years[0].year);
      state.didAutoExpandYear = true;
    }
    for (const y of tree.years) {
      const isExpanded = state.expandedYears.has(y.year);
      const yBtn = document.createElement("button");
      yBtn.className = `nav-item ${state.activeKey === `y:${y.year}` ? "active" : ""}`;
      yBtn.innerHTML = `
        <span class="nav-label">${isExpanded ? "▾" : "▸"} ${y.year}</span>
        <span class="count">${y.count}</span>
      `;
      yBtn.onclick = () => {
        if (state.expandedYears.has(y.year)) state.expandedYears.delete(y.year);
        else state.expandedYears.add(y.year);
        selectFilter(
          `y:${y.year}`,
          { year: y.year, month: null, folder_rel: null, favorites_only: false, tag: null, album_id: null },
          `${y.year}`
        );
      };
      yearsTree.appendChild(yBtn);

      if (isExpanded) {
        for (const m of y.months) {
          const mKey = `ym:${y.year}-${m.month}`;
          const mBtn = document.createElement("button");
          mBtn.className = `nav-item sub ${state.activeKey === mKey ? "active" : ""}`;
          mBtn.innerHTML = `
            <span class="nav-label">${MONTH_NAMES[m.month] || m.month}</span>
            <span class="count">${m.count}</span>
          `;
          mBtn.onclick = () => {
            selectFilter(
              mKey,
              { year: y.year, month: m.month, folder_rel: null, favorites_only: false, tag: null, album_id: null },
              `${y.year} · ${MONTH_NAMES[m.month] || m.month}`
            );
          };
          yearsTree.appendChild(mBtn);
        }
      }
    }

    // Tags
    const tagsSection = el("tags-section");
    const tagsTree = el("tags-tree");
    tagsTree.innerHTML = "";
    if (state.allTags.length > 0) {
      tagsSection.classList.remove("hidden");
      for (const t of state.allTags) {
        const tKey = `t:${t.name}`;
        const tBtn = document.createElement("button");
        tBtn.className = `nav-item ${state.activeKey === tKey ? "active" : ""}`;
        tBtn.innerHTML = `
          <span class="nav-label"># ${t.name}</span>
          <span class="count">${t.count}</span>
        `;
        tBtn.onclick = () => {
          selectFilter(
            tKey,
            { year: null, month: null, folder_rel: null, favorites_only: false, tag: t.name, album_id: null },
            `# ${t.name}`
          );
        };
        tagsTree.appendChild(tBtn);
      }
    } else {
      tagsSection.classList.add("hidden");
    }

    // Virtual Albums (also Drag & Drop targets)
    const albumsTree = el("albums-tree");
    albumsTree.innerHTML = "";
    for (const a of state.albums) {
      const aKey = `alb:${a.id}`;
      const row = document.createElement("button");
      row.className = `nav-item album-item ${state.activeKey === aKey ? "active" : ""}`;
      row.title = a.name;

      const label = document.createElement("span");
      label.className = "nav-label";
      label.textContent = a.name;

      const right = document.createElement("span");
      right.style.display = "inline-flex";
      right.style.alignItems = "center";
      right.style.gap = "5px";

      const cnt = document.createElement("span");
      cnt.className = "count";
      cnt.textContent = String(a.count);

      const del = document.createElement("span");
      del.className = "album-del";
      del.title = "Virtuelles Album löschen";
      del.textContent = "×";
      del.onclick = async (e) => {
        e.stopPropagation();
        await invoke("delete_album", { albumId: a.id });
        if (state.filter.album_id === a.id) {
          await selectFilter("all", { year: null, month: null, folder_rel: null, favorites_only: false, tag: null, album_id: null }, "Alle Fotos");
        } else {
          await refreshSidebar();
        }
      };

      right.appendChild(cnt);
      right.appendChild(del);
      row.appendChild(label);
      row.appendChild(right);

      row.onclick = () => {
        selectFilter(
          aKey,
          { year: null, month: null, folder_rel: null, favorites_only: false, tag: null, album_id: a.id },
          `Album: ${a.name}`
        );
      };

      row.addEventListener("dragover", (e) => {
        if (e.dataTransfer?.types.includes("application/x-fotokiste-ids")) {
          e.preventDefault();
          row.classList.add("drag-over");
        }
      });
      row.addEventListener("dragleave", () => row.classList.remove("drag-over"));
      row.addEventListener("drop", async (e) => {
        e.preventDefault();
        row.classList.remove("drag-over");
        const raw = e.dataTransfer?.getData("application/x-fotokiste-ids");
        if (!raw) return;
        try {
          const ids = JSON.parse(raw);
          if (Array.isArray(ids) && ids.length > 0) {
            await addIdsToAlbum(a.id, ids);
          }
        } catch { /* ignore */ }
      });

      albumsTree.appendChild(row);
    }

    // Folders
    const foldersTree = el("folders-tree");
    foldersTree.innerHTML = "";
    for (const f of tree.folders) {
      const fKey = `f:${f.folder_rel}`;
      const fBtn = document.createElement("button");
      fBtn.className = `nav-item ${state.activeKey === fKey ? "active" : ""}`;
      fBtn.title = f.folder_rel;
      fBtn.innerHTML = `
        <span class="nav-label">${f.folder_rel}</span>
        <span class="count">${f.count}</span>
      `;
      fBtn.onclick = () => {
        selectFilter(
          fKey,
          { year: null, month: null, folder_rel: f.folder_rel, favorites_only: false, tag: null, album_id: null },
          f.folder_rel
        );
      };
      foldersTree.appendChild(fBtn);
    }
  }

  // New album inline creator
  function openNewAlbumInput(photoIdsToAssign = null) {
    state.pendingAlbumPhotoIds = photoIdsToAssign;
    const row = el("album-new-row");
    const input = el("album-new-input");
    row.classList.remove("hidden");
    input.value = "";
    input.focus();
  }

  el("btn-new-album").onclick = () => {
    const row = el("album-new-row");
    if (row.classList.contains("hidden")) openNewAlbumInput(null);
    else row.classList.add("hidden");
  };

  el("album-new-input").addEventListener("keydown", async (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      const name = e.target.value.trim();
      if (!name) return;
      const alb = await invoke("create_album", { name });
      el("album-new-row").classList.add("hidden");
      e.target.value = "";
      const pending = state.pendingAlbumPhotoIds;
      state.pendingAlbumPhotoIds = null;
      if (pending && pending.length > 0) {
        await addIdsToAlbum(alb.id, pending);
      } else {
        await refreshSidebar();
      }
    } else if (e.key === "Escape") {
      state.pendingAlbumPhotoIds = null;
      el("album-new-row").classList.add("hidden");
    }
  });

  async function selectFilter(key, partialFilter, title) {
    state.activeKey = key;
    state.filter = { ...state.filter, ...partialFilter };
    state.selectedIds.clear();
    state.lastSelectedIdx = -1;
    if (title) {
      el("view-title").textContent = title;
    }
    await refreshSidebar();
    await loadPhotos();
  }

  async function toggleFavoriteOnPhoto(photo, cardStarBtn = null) {
    const newVal = await invoke("toggle_favorite", { photoId: photo.id });
    photo.is_favorite = Boolean(newVal);
    if (cardStarBtn) {
      cardStarBtn.classList.toggle("is-fav", photo.is_favorite);
      cardStarBtn.textContent = photo.is_favorite ? "★" : "☆";
    }
    if (state.lightboxIndex >= 0 && state.photos[state.lightboxIndex]?.id === photo.id) {
      renderLightboxFav(photo);
    }
    await refreshSidebar();
    if (state.activeKey === "favs" || state.stickyFav) {
      if (!photo.is_favorite) {
        await loadPhotos();
      }
    }
  }

  // Context Menu
  function closeCtxMenu() {
    el("ctx-menu").classList.add("hidden");
  }

  function openCtxMenu(x, y, clickedPhoto, clickedIdx) {
    const menu = el("ctx-menu");
    menu.innerHTML = "";

    const targetIds = state.selectedIds.has(clickedPhoto.id)
      ? Array.from(state.selectedIds)
      : [clickedPhoto.id];
    const targetPhotos = state.photos.filter((p) => targetIds.includes(p.id));

    const addItem = (label, handler, rightText = "") => {
      const btn = document.createElement("button");
      btn.className = "ctx-item";
      btn.innerHTML = `<span>${label}</span>${rightText ? `<span class="count">${rightText}</span>` : ""}`;
      btn.onclick = async () => {
        closeCtxMenu();
        await handler();
      };
      menu.appendChild(btn);
    };

    const addSep = () => {
      const s = document.createElement("div");
      s.className = "ctx-sep";
      menu.appendChild(s);
    };

    const addLabel = (txt) => {
      const d = document.createElement("div");
      d.className = "ctx-label";
      d.textContent = txt;
      menu.appendChild(d);
    };

    addItem("Öffnen", () => openLightbox(clickedIdx, false));
    const allFav = targetPhotos.every((p) => p.is_favorite);
    addItem(allFav ? "☆ Favorit entfernen" : "★ Als Favorit markieren", async () => {
      for (const p of targetPhotos) {
        if (allFav ? p.is_favorite : !p.is_favorite) {
          await invoke("toggle_favorite", { photoId: p.id });
        }
      }
      await refreshSidebar();
      await loadPhotos();
    }, targetIds.length > 1 ? `${targetIds.length}` : "");

    addSep();
    addLabel(targetIds.length > 1 ? `Zu Album (${targetIds.length} Fotos)` : "Zu Album hinzufügen");
    for (const a of state.albums) {
      addItem(`+ ${a.name}`, () => addIdsToAlbum(a.id, targetIds), String(a.count));
    }
    addItem("⊕ Neues Album…", () => openNewAlbumInput(targetIds));

    if (state.filter.album_id != null) {
      const curAlbId = state.filter.album_id;
      addSep();
      addItem("Aus diesem Album entfernen", async () => {
        await invoke("remove_photos_from_album", { albumId: curAlbId, photoIds: targetIds });
        state.selectedIds.clear();
        await refreshSidebar();
        await loadPhotos();
      });
    }

    addSep();
    addItem("Im Explorer zeigen", () => invoke("reveal_in_explorer", { photoId: clickedPhoto.id }));

    menu.classList.remove("hidden");
    const rect = menu.getBoundingClientRect();
    const left = Math.min(x, window.innerWidth - rect.width - 8);
    const top = Math.min(y, window.innerHeight - rect.height - 8);
    menu.style.left = `${Math.max(8, left)}px`;
    menu.style.top = `${Math.max(8, top)}px`;
  }

  window.addEventListener("click", (e) => {
    const menu = el("ctx-menu");
    if (!menu.classList.contains("hidden") && !menu.contains(e.target)) {
      closeCtxMenu();
    }
  });

  async function loadPhotos() {
    const queryFilter = {
      ...state.filter,
      favorites_only: Boolean(state.filter.favorites_only || state.stickyFav),
    };
    const photos = await invoke("get_photos", { filter: queryFilter });
    state.photos = photos;
    const validIds = new Set(photos.map((p) => p.id));
    for (const id of Array.from(state.selectedIds)) {
      if (!validIds.has(id)) state.selectedIds.delete(id);
    }

    const countText = `${photos.length} ${photos.length === 1 ? "Foto" : "Fotos"}`;
    el("view-count").textContent = countText;
    el("btn-slideshow").disabled = photos.length === 0;

    const grid = el("photo-grid");
    const empty = el("empty-state");
    grid.innerHTML = "";

    if (photos.length === 0) {
      empty.classList.remove("hidden");
      updateSelectionUI();
      return;
    }
    empty.classList.add("hidden");

    const frag = document.createDocumentFragment();
    photos.forEach((p, idx) => {
      const card = document.createElement("div");
      const isSel = state.selectedIds.has(p.id);
      card.className = `photo-card${isSel ? " selected" : ""}`;
      card.dataset.photoId = String(p.id);
      card.draggable = true;
      card.title = `${p.filename}\n${p.taken_at}${p.tags?.length ? `\nTags: ${p.tags.join(", ")}` : ""}`;

      const img = document.createElement("img");
      img.loading = "lazy";
      img.decoding = "async";
      img.crossOrigin = "anonymous";
      img.src = photoUrl("thumb", p.id);
      img.alt = p.filename;
      const wbFilter = ensureWbFilter(p.id, p.wb_r ?? 1, p.wb_g ?? 1, p.wb_b ?? 1);
      if (wbFilter) img.style.filter = wbFilter;

      const chk = document.createElement("button");
      chk.className = "card-check";
      chk.title = "Auswählen (Klick / Shift+Klick)";
      chk.textContent = isSel ? "✓" : "";
      chk.onclick = (e) => {
        e.stopPropagation();
        toggleSelectionAt(idx, { range: e.shiftKey });
      };

      const star = document.createElement("button");
      star.className = `card-fav ${p.is_favorite ? "is-fav" : ""}`;
      star.title = "Favorit (F)";
      star.textContent = p.is_favorite ? "★" : "☆";
      star.onclick = (e) => {
        e.stopPropagation();
        toggleFavoriteOnPhoto(p, star);
      };

      card.appendChild(img);
      card.appendChild(chk);
      card.appendChild(star);

      card.onclick = (e) => {
        if (e.ctrlKey || e.metaKey || e.shiftKey || state.selectedIds.size > 0) {
          toggleSelectionAt(idx, { range: e.shiftKey });
        } else {
          openLightbox(idx, false);
        }
      };

      card.ondblclick = () => openLightbox(idx, false);

      card.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        if (!state.selectedIds.has(p.id)) {
          state.selectedIds.clear();
          state.selectedIds.add(p.id);
          state.lastSelectedIdx = idx;
          updateSelectionUI();
        }
        openCtxMenu(e.clientX, e.clientY, p, idx);
      });

      card.addEventListener("dragstart", (e) => {
        const ids = state.selectedIds.has(p.id) ? Array.from(state.selectedIds) : [p.id];
        e.dataTransfer?.setData("application/x-fotokiste-ids", JSON.stringify(ids));
        if (e.dataTransfer) e.dataTransfer.effectAllowed = "copy";
      });

      frag.appendChild(card);
    });
    grid.appendChild(frag);
    updateSelectionUI();
  }

  // Lightbox & Slideshow
  function openLightbox(index, startSlideshow = false) {
    if (state.photos.length === 0) return;
    closeCtxMenu();
    state.lightboxIndex = (index + state.photos.length) % state.photos.length;
    setPipetteMode(false);
    renderLightboxPhoto();
    el("lightbox").classList.remove("hidden");
    el("lightbox").focus();
    if (startSlideshow) startSlideshowTimer();
    else stopSlideshowTimer();
  }

  function closeLightbox() {
    stopSlideshowTimer();
    setPipetteMode(false);
    el("wb-panel").classList.add("hidden");
    el("lb-wb-toggle").classList.remove("is-active");
    el("lightbox").classList.add("hidden");
    state.lightboxIndex = -1;
  }

  function renderLightboxFav(p) {
    const btn = el("lb-fav");
    btn.textContent = p.is_favorite ? "★ Favorit" : "☆ Favorit";
    btn.classList.toggle("btn-fav-active", Boolean(p.is_favorite));
  }

  function renderLightboxTags(p) {
    const wrap = el("lb-tag-chips");
    wrap.innerHTML = "";
    for (const tagName of p.tags || []) {
      const chip = document.createElement("span");
      chip.className = "tag-chip";
      const label = document.createElement("span");
      label.textContent = `#${tagName}`;
      const del = document.createElement("button");
      del.className = "tag-chip-del";
      del.title = "Tag entfernen";
      del.textContent = "×";
      del.onclick = async () => {
        p.tags = await invoke("remove_photo_tag", { photoId: p.id, tagName });
        renderLightboxTags(p);
        await refreshSidebar();
      };
      chip.appendChild(label);
      chip.appendChild(del);
      wrap.appendChild(chip);
    }
  }

  function renderLightboxPhoto() {
    const p = state.photos[state.lightboxIndex];
    if (!p) return;

    const lbImg = el("lb-img");
    lbImg.src = photoUrl("full", p.id);
    const r = p.wb_r ?? 1;
    const g = p.wb_g ?? 1;
    const b = p.wb_b ?? 1;
    state.wbBase = { r, g, b };
    lbImg.style.filter = ensureWbFilter(p.id, r, g, b);
    el("wb-warmth").value = "0";
    el("wb-warmth-val").textContent = "0";

    el("lb-filename").textContent = p.filename;
    el("lb-details").textContent = `${p.taken_at} · ${p.folder_rel}`;
    el("lb-index").textContent = `${state.lightboxIndex + 1} / ${state.photos.length}`;

    renderLightboxFav(p);
    renderLightboxTags(p);

    if (state.photos.length > 1) {
      const next = state.photos[(state.lightboxIndex + 1) % state.photos.length];
      const preload = new Image();
      preload.crossOrigin = "anonymous";
      preload.src = photoUrl("full", next.id);
    }
  }

  function stepLightbox(delta) {
    if (state.photos.length === 0) return;
    setPipetteMode(false);
    state.lightboxIndex = (state.lightboxIndex + delta + state.photos.length) % state.photos.length;
    renderLightboxPhoto();
  }

  function startSlideshowTimer() {
    stopSlideshowTimer();
    el("lb-play").textContent = "⏸ Pause";
    state.slideshowTimer = setInterval(() => stepLightbox(1), 4000);
  }

  function stopSlideshowTimer() {
    if (state.slideshowTimer) {
      clearInterval(state.slideshowTimer);
      state.slideshowTimer = null;
    }
    el("lb-play").textContent = "▶ Dia-Show";
  }

  function toggleSlideshow() {
    if (state.slideshowTimer) stopSlideshowTimer();
    else startSlideshowTimer();
  }

  // White Balance Logic
  function updateGridCardFilter(photoId, filterStr) {
    const img = document.querySelector(`.photo-card[data-photo-id="${photoId}"] img`);
    if (img) img.style.filter = filterStr;
  }

  async function savePhotoWb(p, r, g, b, updateBase = true) {
    p.wb_r = r;
    p.wb_g = g;
    p.wb_b = b;
    if (updateBase) state.wbBase = { r, g, b };
    const filterStr = ensureWbFilter(p.id, r, g, b);
    el("lb-img").style.filter = filterStr;
    updateGridCardFilter(p.id, filterStr);
    await invoke("set_white_balance", { photoId: p.id, wbR: r, wbG: g, wbB: b });
  }

  function drawLbToCanvas(maxDim = 320) {
    const img = el("lb-img");
    if (!img.naturalWidth || !img.naturalHeight) return null;
    const scale = Math.min(1, maxDim / Math.max(img.naturalWidth, img.naturalHeight));
    const w = Math.max(1, Math.round(img.naturalWidth * scale));
    const h = Math.max(1, Math.round(img.naturalHeight * scale));
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    ctx.drawImage(img, 0, 0, w, h);
    return { canvas, ctx, w, h };
  }

  function computeGainsFromRgb(rVal, gVal, bVal) {
    const sr = Math.max(8, rVal);
    const sg = Math.max(8, gVal);
    const sb = Math.max(8, bVal);
    const gray = (sr + sg + sb) / 3;
    const clamp = (v) => Math.max(0.5, Math.min(2.0, v));
    const r = clamp(gray / sr);
    const g = clamp(gray / sg);
    const b = clamp(gray / sb);
    const norm = (r + g + b) / 3;
    return { r: r / norm, g: g / norm, b: b / norm };
  }

  el("wb-auto").onclick = async () => {
    const p = state.photos[state.lightboxIndex];
    if (!p) return;
    const drawn = drawLbToCanvas(180);
    if (!drawn) return;
    const data = drawn.ctx.getImageData(0, 0, drawn.w, drawn.h).data;
    let sumR = 0, sumG = 0, sumB = 0, cnt = 0;
    for (let i = 0; i < data.length; i += 4) {
      const r = data[i], g = data[i + 1], b = data[i + 2];
      const maxC = Math.max(r, g, b);
      const minC = Math.min(r, g, b);
      if (minC > 12 && maxC < 245) {
        sumR += r;
        sumG += g;
        sumB += b;
        cnt++;
      }
    }
    if (cnt === 0) return;
    const gains = computeGainsFromRgb(sumR / cnt, sumG / cnt, sumB / cnt);
    el("wb-warmth").value = "0";
    el("wb-warmth-val").textContent = "0";
    await savePhotoWb(p, gains.r, gains.g, gains.b, true);
  };

  function setPipetteMode(active) {
    state.pipetteMode = active;
    el("lb-img").classList.toggle("pipette-active", active);
    el("wb-pipette").classList.toggle("is-active", active);
  }

  el("wb-pipette").onclick = () => setPipetteMode(!state.pipetteMode);

  el("lb-img").addEventListener("click", async (e) => {
    if (!state.pipetteMode) return;
    const p = state.photos[state.lightboxIndex];
    if (!p) return;

    const img = el("lb-img");
    const rect = img.getBoundingClientRect();
    if (!rect.width || !rect.height) return;

    const drawn = drawLbToCanvas(640);
    if (!drawn) return;
    const nx = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    const ny = Math.max(0, Math.min(1, (e.clientY - rect.top) / rect.height));
    const cx = Math.round(nx * (drawn.w - 1));
    const cy = Math.round(ny * (drawn.h - 1));

    let sumR = 0, sumG = 0, sumB = 0, cnt = 0;
    for (let dy = -2; dy <= 2; dy++) {
      for (let dx = -2; dx <= 2; dx++) {
        const px = cx + dx;
        const py = cy + dy;
        if (px >= 0 && px < drawn.w && py >= 0 && py < drawn.h) {
          const d = drawn.ctx.getImageData(px, py, 1, 1).data;
          sumR += d[0];
          sumG += d[1];
          sumB += d[2];
          cnt++;
        }
      }
    }
    if (cnt === 0) return;
    const gains = computeGainsFromRgb(sumR / cnt, sumG / cnt, sumB / cnt);
    el("wb-warmth").value = "0";
    el("wb-warmth-val").textContent = "0";
    setPipetteMode(false);
    await savePhotoWb(p, gains.r, gains.g, gains.b, true);
  });

  let wbSaveTimer = null;
  el("wb-warmth").addEventListener("input", (e) => {
    const p = state.photos[state.lightboxIndex];
    if (!p) return;
    const val = Number(e.target.value);
    el("wb-warmth-val").textContent = String(val);
    const delta = val / 100;
    const r = Math.max(0.4, Math.min(2.5, state.wbBase.r * (1 + delta)));
    const g = state.wbBase.g;
    const b = Math.max(0.4, Math.min(2.5, state.wbBase.b * (1 - delta)));

    p.wb_r = r;
    p.wb_g = g;
    p.wb_b = b;
    const filterStr = ensureWbFilter(p.id, r, g, b);
    el("lb-img").style.filter = filterStr;
    updateGridCardFilter(p.id, filterStr);

    clearTimeout(wbSaveTimer);
    wbSaveTimer = setTimeout(() => {
      invoke("set_white_balance", { photoId: p.id, wbR: r, wbG: g, wbB: b }).catch(() => {});
    }, 120);
  });

  el("wb-reset").onclick = async () => {
    const p = state.photos[state.lightboxIndex];
    if (!p) return;
    setPipetteMode(false);
    el("wb-warmth").value = "0";
    el("wb-warmth-val").textContent = "0";
    await savePhotoWb(p, 1.0, 1.0, 1.0, true);
  };

  function toggleWbPanel() {
    const panel = el("wb-panel");
    const open = panel.classList.toggle("hidden") === false;
    el("lb-wb-toggle").classList.toggle("is-active", open);
    if (!open) setPipetteMode(false);
  }
  el("lb-wb-toggle").onclick = toggleWbPanel;
  el("lb-editor-close").onclick = () => {
    el("wb-panel").classList.add("hidden");
    el("lb-wb-toggle").classList.remove("is-active");
    setPipetteMode(false);
  };

  // Navigation & Actions
  el("btn-fav-filter").onclick = () => {
    state.stickyFav = !state.stickyFav;
    el("btn-fav-filter").classList.toggle("btn-fav-active", state.stickyFav);
    loadPhotos();
  };

  el("nav-all").onclick = () => {
    state.stickyFav = false;
    el("btn-fav-filter").classList.remove("btn-fav-active");
    selectFilter("all", { year: null, month: null, folder_rel: null, favorites_only: false, tag: null, album_id: null }, "Alle Fotos");
  };
  el("nav-favs").onclick = () => {
    selectFilter("favs", { year: null, month: null, folder_rel: null, favorites_only: true, tag: null, album_id: null }, "★ Favoriten");
  };

  const triggerPick = async () => {
    try {
      await invoke("pick_and_scan_folder");
    } catch (err) {
      el("progress-wrap").classList.remove("hidden");
      el("progress-fill").style.width = "0%";
      el("progress-text").textContent = `Fehler: ${err?.message || err}`;
    }
  };
  el("btn-add-folder").onclick = triggerPick;
  el("btn-empty-pick").onclick = triggerPick;
  el("btn-rescan").onclick = () => invoke("rescan_all");

  // Picasa-style Folder Manager
  function renderFolderManager() {
    const list = el("fm-list");
    list.innerHTML = "";
    if (!state.roots.length) {
      const empty = document.createElement("div");
      empty.className = "fm-empty";
      empty.textContent = "Noch keine Foto-Ordner hinzugefügt.";
      list.appendChild(empty);
      return;
    }

    const modes = [
      { key: "always", label: "Immer" },
      { key: "once", label: "Einmal" },
      { key: "never", label: "Aus" },
    ];

    for (const r of state.roots) {
      const row = document.createElement("div");
      row.className = "fm-row";

      const info = document.createElement("div");
      info.className = "fm-info";

      const pathEl = document.createElement("div");
      pathEl.className = "fm-path";
      pathEl.title = r.path;
      pathEl.textContent = r.path;

      const metaEl = document.createElement("div");
      metaEl.className = "fm-meta";
      const countText = `${r.photo_count ?? 0} ${(r.photo_count ?? 0) === 1 ? "Foto" : "Fotos"}`;
      metaEl.textContent = r.scan_incomplete ? `${countText} · Scan unvollständig` : countText;

      info.appendChild(pathEl);
      info.appendChild(metaEl);

      const actions = document.createElement("div");
      actions.className = "fm-actions";

      const seg = document.createElement("div");
      seg.className = "seg-group";
      for (const m of modes) {
        const b = document.createElement("button");
        b.className = `seg-btn ${r.scan_mode === m.key ? "active" : ""}`;
        b.textContent = m.label;
        b.onclick = async () => {
          await invoke("set_root_scan_mode", { rootId: r.id, scanMode: m.key });
          r.scan_mode = m.key;
          renderFolderManager();
        };
        seg.appendChild(b);
      }

      const scanBtn = document.createElement("button");
      scanBtn.className = "btn btn-sm";
      scanBtn.title = "Diesen Ordner jetzt scannen";
      scanBtn.textContent = "↻";
      scanBtn.onclick = async () => {
        closeFolderManager();
        await invoke("scan_single_root", { rootId: r.id });
      };

      const delBtn = document.createElement("button");
      delBtn.className = "btn btn-sm";
      delBtn.title = "Ordner aus FotoKiste entfernen (Originale bleiben erhalten)";
      delBtn.textContent = "×";
      delBtn.onclick = async () => {
        await invoke("remove_root", { rootId: r.id });
        await refreshSidebar();
        await loadPhotos();
      };

      actions.appendChild(seg);
      actions.appendChild(scanBtn);
      actions.appendChild(delBtn);

      row.appendChild(info);
      row.appendChild(actions);
      list.appendChild(row);
    }
  }

  function openFolderManager() {
    renderFolderManager();
    el("folder-modal").classList.remove("hidden");
  }

  function closeFolderManager() {
    el("folder-modal").classList.add("hidden");
  }

  el("btn-folders").onclick = openFolderManager;
  el("fm-close").onclick = closeFolderManager;
  el("fm-close-x").onclick = closeFolderManager;
  el("fm-add").onclick = async () => {
    closeFolderManager();
    await triggerPick();
  };
  el("folder-modal").addEventListener("click", (e) => {
    if (e.target === el("folder-modal")) closeFolderManager();
  });

  let searchDebounce = null;
  el("search-input").addEventListener("input", (e) => {
    clearTimeout(searchDebounce);
    searchDebounce = setTimeout(() => {
      state.filter.search = e.target.value;
      loadPhotos();
    }, 180);
  });

  el("btn-slideshow").onclick = () => openLightbox(0, true);
  el("lb-close").onclick = closeLightbox;
  el("lb-prev").onclick = () => { stopSlideshowTimer(); stepLightbox(-1); };
  el("lb-next").onclick = () => { stopSlideshowTimer(); stepLightbox(1); };
  el("lb-play").onclick = toggleSlideshow;
  el("lb-fav").onclick = () => {
    const p = state.photos[state.lightboxIndex];
    if (!p) return;
    const cardStar = document.querySelector(`.photo-card[data-photo-id="${p.id}"] .card-fav`);
    toggleFavoriteOnPhoto(p, cardStar);
  };
  el("lb-reveal").onclick = () => {
    const p = state.photos[state.lightboxIndex];
    if (p) invoke("reveal_in_explorer", { photoId: p.id }).catch(() => {});
  };

  // Tag input in Lightbox: instant commit on datalist pick OR Enter
  let tagSubmitting = false;
  async function commitTagInput(inputEl) {
    if (tagSubmitting) return;
    const p = state.photos[state.lightboxIndex];
    const tagName = inputEl.value.trim();
    if (!p || !tagName) return;
    tagSubmitting = true;
    try {
      p.tags = await invoke("add_photo_tag", { photoId: p.id, tagName });
      inputEl.value = "";
      renderLightboxTags(p);
      await refreshSidebar();
    } finally {
      tagSubmitting = false;
    }
  }

  const tagInput = el("lb-tag-input");
  tagInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      commitTagInput(e.target);
    } else if (e.key === "Escape") {
      e.target.blur();
    }
  });
  tagInput.addEventListener("input", (e) => {
    const val = e.target.value.trim();
    if (!val) return;
    // Selecting an entry from <datalist> fires input with insertReplacementText or undefined inputType
    if (!e.inputType || e.inputType === "insertReplacementText") {
      if (state.allTags.some((t) => t.name.toLowerCase() === val.toLowerCase())) {
        commitTagInput(e.target);
      }
    }
  });
  tagInput.addEventListener("change", (e) => {
    const val = e.target.value.trim();
    if (val && state.allTags.some((t) => t.name.toLowerCase() === val.toLowerCase())) {
      commitTagInput(e.target);
    }
  });

  window.addEventListener("keydown", (e) => {
    const lbHidden = el("lightbox").classList.contains("hidden");
    const inInput = document.activeElement?.tagName === "INPUT";

    if (lbHidden) {
      if (!inInput && e.key === "Escape") {
        if (!el("folder-modal").classList.contains("hidden")) {
          closeFolderManager();
          return;
        }
        closeCtxMenu();
        clearSelection();
      } else if (!inInput && (e.ctrlKey || e.metaKey) && (e.key === "a" || e.key === "A")) {
        e.preventDefault();
        state.photos.forEach((p) => state.selectedIds.add(p.id));
        updateSelectionUI();
      }
      return;
    }

    if (document.activeElement === tagInput) return;

    if (e.key === "Escape") closeLightbox();
    else if (e.key === "ArrowLeft") { stopSlideshowTimer(); stepLightbox(-1); }
    else if (e.key === "ArrowRight") { stopSlideshowTimer(); stepLightbox(1); }
    else if (e.key === " ") { e.preventDefault(); toggleSlideshow(); }
    else if (e.key === "f" || e.key === "F") {
      const p = state.photos[state.lightboxIndex];
      if (p) {
        const cardStar = document.querySelector(`.photo-card[data-photo-id="${p.id}"] .card-fav`);
        toggleFavoriteOnPhoto(p, cardStar);
      }
    } else if (e.key === "t" || e.key === "T") {
      e.preventDefault();
      tagInput.focus();
    } else if (e.key === "e" || e.key === "E" || e.key === "w" || e.key === "W") {
      e.preventDefault();
      toggleWbPanel();
    }
  });

  // Listen for indexer progress (with live batch UI refresh throttled)
  let lastBatchRefresh = 0;
  let batchRefreshInFlight = false;
  listen("scan-progress", async (event) => {
    const { phase, current, total, message } = event.payload;
    const wrap = el("progress-wrap");
    const fill = el("progress-fill");
    const text = el("progress-text");

    wrap.classList.remove("hidden");
    text.textContent = message;
    el("status-text").textContent = message;

    if (total > 0) {
      const pct = Math.min(100, Math.round((current / total) * 100));
      fill.style.width = `${pct}%`;
    } else {
      fill.style.width = phase === "done" ? "100%" : "25%";
    }

    if (phase === "batch") {
      const now = Date.now();
      if (!batchRefreshInFlight && now - lastBatchRefresh >= 1500) {
        batchRefreshInFlight = true;
        lastBatchRefresh = now;
        try {
          await refreshSidebar();
          if (state.lightboxIndex < 0) {
            await loadPhotos();
          }
        } finally {
          batchRefreshInFlight = false;
        }
      }
    } else if (phase === "done") {
      await refreshSidebar();
      await loadPhotos();
      setTimeout(() => wrap.classList.add("hidden"), 2500);
    }
  });

  // Initial load + automatic background scan for "always" / interrupted "once" roots
  (async () => {
    await refreshSidebar();
    await loadPhotos();
    invoke("auto_scan_on_start").catch(() => {});
  })();
})();
