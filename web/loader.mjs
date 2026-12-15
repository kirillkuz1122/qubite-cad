import { parseSTL, demoSTL } from './stl.mjs';

self.onmessage = ({ data }) => {
  try {
    const mesh = parseSTL(data.buffer ?? demoSTL());
    self.postMessage({ ...mesh }, [mesh.vertices.buffer]);
  } catch (error) {
    self.postMessage({ error: error.message });
  }
};
