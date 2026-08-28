import torch
import torch.nn as nn
import torch.nn.functional as F

class HexudonDualHeadNet(nn.Module):
    """
    Dual-Head Residual Convolutional Neural Network for HEXUDON state evaluation and policy prediction.
    Operates offline with fast CPU inference.
    """
    def __init__(self, in_channels: int = 12, num_actions: int = 7):
        super().__init__()

        # Feature Extractor Backbone
        self.conv1 = nn.Conv2d(in_channels, 32, kernel_size=3, padding=1)
        self.bn1 = nn.BatchNorm2d(32)
        
        self.conv2 = nn.Conv2d(32, 64, kernel_size=3, padding=1)
        self.bn2 = nn.BatchNorm2d(64)

        self.conv3 = nn.Conv2d(64, 64, kernel_size=3, padding=1)
        self.bn3 = nn.BatchNorm2d(64)

        # Global spatial aggregation (handles any map size 8x8 to 32x32)
        self.pool = nn.AdaptiveAvgPool2d((4, 4))

        # Policy Head (Direction probabilities)
        self.policy_fc1 = nn.Linear(64 * 4 * 4, 128)
        self.policy_fc2 = nn.Linear(128, num_actions)

        # Value Head (Expected game win / score evaluation in [-1, 1])
        self.value_fc1 = nn.Linear(64 * 4 * 4, 64)
        self.value_fc2 = nn.Linear(64, 1)

    def forward(self, x: torch.Tensor) -> tuple[torch.Tensor, torch.Tensor]:
        # Backbone forward
        x = F.relu(self.bn1(self.conv1(x)))
        x = F.relu(self.bn2(self.conv2(x)))
        x = F.relu(self.bn3(self.conv3(x)))
        x = self.pool(x)
        x_flat = x.view(x.size(0), -1)

        # Policy Head
        p = F.relu(self.policy_fc1(x_flat))
        policy_logits = self.policy_fc2(p)

        # Value Head
        v = F.relu(self.value_fc1(x_flat))
        value = torch.tanh(self.value_fc2(v))

        return policy_logits, value
