use crate::messages::{Detection, Image, ObjectClass};
use anyhow::{anyhow, Result};
use burn::tensor::{Device, Tensor, TensorData};
use image::{imageops, ImageBuffer, Rgb};
use yolox_burn::model::{boxes::nms, weights::YoloxNano, yolox::Yolox};

type Detect = Box<dyn FnMut(&Image) -> Result<Vec<Detection>> + Send>;

const SIDE: u32 = 416;

pub fn load(cpu: bool) -> Result<Detect> {
    let device = if cpu {
        Device::flex()
    } else {
        Device::wgpu(Default::default())
    };
    eprintln!("Loading YOLOX-Nano on {device:?}");
    let model = Yolox::yolox_nano_pretrained(YoloxNano::Coco, &device)
        .map_err(|e| anyhow!("Cannot load YOLOX-Nano weights: {e}"))?;
    let mut detect: Detect = Box::new(move |image| {
        let view =
            ImageBuffer::<Rgb<u8>, _>::from_raw(image.width, image.height, image.rgb.as_slice())
                .ok_or_else(|| anyhow!("invalid RGB image"))?;
        let scaled = imageops::resize(&view, SIDE, SIDE, imageops::FilterType::Triangle);
        let data =
            TensorData::new(scaled.into_raw(), [SIDE as usize, SIDE as usize, 3]).convert::<f32>();
        let input = Tensor::<3>::from_data(data, &device)
            .permute([2, 0, 1])
            .unsqueeze::<4>();
        let prediction = model.forward(input);
        let [_, count, outputs] = prediction.dims();
        let boxes = prediction.clone().slice([0..1, 0..count, 0..4]);
        let objectness = prediction.clone().slice([0..1, 0..count, 4..5]);
        let scores = prediction.slice([0..1, 0..count, 5..outputs]) * objectness;
        let mut detections = Vec::new();
        for (class, boxes) in nms(boxes, scores, 0.65, 0.5)[0].iter().enumerate() {
            for b in boxes {
                let class = match COCO.get(class) {
                    Some(&"person") => ObjectClass::Person,
                    Some(label) => ObjectClass::Other((*label).to_owned()),
                    None => return Err(anyhow!("unknown YOLOX class {class}")),
                };
                let x = |v: f32| (v / SIDE as f32).clamp(0., 1.) * image.width as f32;
                let y = |v: f32| (v / SIDE as f32).clamp(0., 1.) * image.height as f32;
                detections.push(Detection {
                    class,
                    confidence: b.confidence,
                    min: [x(b.xmin), y(b.ymin)],
                    size: [x(b.xmax) - x(b.xmin), y(b.ymax) - y(b.ymin)],
                });
            }
        }
        Ok(detections)
    });
    // Include backend compilation and readback in warmup, outside the freshness budget.
    detect(&Image {
        width: SIDE,
        height: SIDE,
        rgb: vec![0; (SIDE * SIDE * 3) as usize],
    })?;
    Ok(detect)
}

// Contiguous output order of the pretrained YOLOX COCO head.
const COCO: [&str; 80] = [
    "person",
    "bicycle",
    "car",
    "motorcycle",
    "airplane",
    "bus",
    "train",
    "truck",
    "boat",
    "traffic light",
    "fire hydrant",
    "stop sign",
    "parking meter",
    "bench",
    "bird",
    "cat",
    "dog",
    "horse",
    "sheep",
    "cow",
    "elephant",
    "bear",
    "zebra",
    "giraffe",
    "backpack",
    "umbrella",
    "handbag",
    "tie",
    "suitcase",
    "frisbee",
    "skis",
    "snowboard",
    "sports ball",
    "kite",
    "baseball bat",
    "baseball glove",
    "skateboard",
    "surfboard",
    "tennis racket",
    "bottle",
    "wine glass",
    "cup",
    "fork",
    "knife",
    "spoon",
    "bowl",
    "banana",
    "apple",
    "sandwich",
    "orange",
    "broccoli",
    "carrot",
    "hot dog",
    "pizza",
    "donut",
    "cake",
    "chair",
    "couch",
    "potted plant",
    "bed",
    "dining table",
    "toilet",
    "tv",
    "laptop",
    "mouse",
    "remote",
    "keyboard",
    "cell phone",
    "microwave",
    "oven",
    "toaster",
    "sink",
    "refrigerator",
    "book",
    "clock",
    "vase",
    "scissors",
    "teddy bear",
    "hair drier",
    "toothbrush",
];
