const dialog = document.querySelector(".team-dialog");
const name = document.querySelector("#person-name");
const work = document.querySelector("#person-work");
const portrait = dialog.querySelector(".team-dialog-front img");
const dialogCard = dialog.querySelector(".team-dialog-card");
const bioPanel = dialog.querySelector(".team-bio");
const bioContent = dialog.querySelector("#person-bio");
const bioTitle = dialog.querySelector("#person-bio-title");
const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
let activeCard = null;
let closing = false;

document.querySelectorAll("[data-person]").forEach((card) => {
  card.addEventListener("click", () => {
    activeCard = card;
    const origin = card.getBoundingClientRect();
    name.textContent = card.dataset.person;
    work.textContent = card.dataset.work;
    portrait.src = card.querySelector("img").src;
    for (const kind of ["linkedin", "github", "email"]) {
      dialog.querySelector(`[data-contact="${kind}"]`).href = kind === "email" ? `mailto:${card.dataset.email}` : card.dataset[kind];
    }
    const bioTemplate = card.dataset.bio ? document.getElementById(`bio-${card.dataset.bio}`) : null;
    bioContent.replaceChildren();
    bioPanel.hidden = !bioTemplate;
    dialog.classList.toggle("has-bio", Boolean(bioTemplate));
    if (bioTemplate) {
      bioContent.append(bioTemplate.content.cloneNode(true));
      bioTitle.textContent = `About ${card.dataset.person.split(" ")[0]}`;
    }
    dialog.showModal();
    dialog.scrollTop = 0;
    bioPanel.scrollTop = 0;
    if (!reducedMotion.matches) {
      const target = dialogCard.getBoundingClientRect();
      const x = origin.left + origin.width / 2 - (target.left + target.width / 2);
      const y = origin.top + origin.height / 2 - (target.top + target.height / 2);
      const angle = Math.atan2(new DOMMatrix(getComputedStyle(card).transform).b, new DOMMatrix(getComputedStyle(card).transform).a) * 180 / Math.PI;
      dialogCard.animate([
        { transform: `translate(${x}px, ${y}px) scale(${origin.width / target.width}, ${origin.height / target.height}) rotateZ(${angle}deg) rotateY(0deg)`, offset: 0 },
        { transform: "translate(0px, 0px) scale(1) rotateZ(0deg) rotateY(0deg)", offset: .55 },
        { transform: "translate(0px, 0px) scale(1) rotateZ(0deg) rotateY(180deg)", offset: 1 },
      ], { duration: 950, easing: "cubic-bezier(.22, 1, .36, 1)" });
    }
  });
});

async function closeProfile() {
  if (!dialog.open || closing) return;
  if (reducedMotion.matches) {
    dialog.close();
    return;
  }
  closing = true;
  const currentTransform = getComputedStyle(dialogCard).transform;
  const bioStyle = getComputedStyle(bioPanel);
  const bioStart = { opacity: bioStyle.opacity, filter: bioStyle.filter, transform: bioStyle.transform };
  dialogCard.getAnimations().forEach(animation => animation.cancel());
  const target = activeCard.getBoundingClientRect();
  const source = dialogCard.getBoundingClientRect();
  const x = target.left + target.width / 2 - (source.left + source.width / 2);
  const y = target.top + target.height / 2 - (source.top + source.height / 2);
  const matrix = new DOMMatrix(getComputedStyle(activeCard).transform);
  const angle = Math.atan2(matrix.b, matrix.a) * 180 / Math.PI;
  dialog.classList.add("is-closing");
  const animations = [dialogCard.animate([
    { transform: currentTransform, opacity: 1 },
    { transform: `translate(${x}px, ${y}px) scale(${target.width / source.width}, ${target.height / source.height}) rotateZ(${angle}deg) rotateY(0deg)`, opacity: 0 },
  ], { duration: 450, easing: "cubic-bezier(.4, 0, .2, 1)", fill: "forwards" })];
  if (!bioPanel.hidden) animations.push(bioPanel.animate([
    bioStart,
    { opacity: 0, filter: "blur(12px)", transform: "translateY(8px)" },
  ], { duration: 250, easing: "ease-out", fill: "forwards" }));
  await Promise.allSettled(animations.map(animation => animation.finished));
  dialog.close();
  animations.forEach(animation => animation.cancel());
  dialog.classList.remove("is-closing");
  closing = false;
}

dialog.querySelector(".team-dialog-close").addEventListener("click", closeProfile);
dialog.addEventListener("cancel", event => {
  event.preventDefault();
  closeProfile();
});
dialog.addEventListener("click", (event) => {
  if (event.target === dialog || event.target.classList.contains("team-profile-layout")) closeProfile();
});
