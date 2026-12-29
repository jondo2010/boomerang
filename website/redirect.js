const chapter = new URL(document.getElementById("chapter").href);
chapter.search = location.search;
chapter.hash = location.hash;
location.replace(chapter);
