interface OpenStreetMapEmbedProps {
  lat: number;
  lon: number;
}

// The embedded page only needs its own scripts. Without allow-same-origin it runs in an opaque origin, and with no
// allow-popups or allow-top-navigation it cannot open windows or navigate the app.
export default function OpenStreetMapEmbed({ lat, lon }: OpenStreetMapEmbedProps) {
  return (
    <iframe
      className="pointer-events-none"
      frameBorder="0"
      height="180"
      loading="lazy"
      marginHeight={0}
      marginWidth={0}
      referrerPolicy="no-referrer"
      sandbox="allow-scripts"
      scrolling="no"
      src={`https://www.openstreetmap.org/export/embed.html?bbox=${lon - 0.01}%2C${lat - 0.01}%2C${lon + 0.01}%2C${
        lat + 0.01
      }&layer=mapnik&marker=${lat}%2C${lon}`}
      width="100%"
    ></iframe>
  );
}
